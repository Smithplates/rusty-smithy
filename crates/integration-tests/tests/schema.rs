//! Smithy 2.0 effective trait values across assembly and interchange.

use std::{collections::BTreeMap, fmt::Write};

use rusty_smithy_ast::{MAX_NODE_DEPTH, Node, NodeKind, StatementKind};
use rusty_smithy_build as _;
use rusty_smithy_build_executable as _;
use rusty_smithy_interpreter::{
    AssemblyReport, DiagnosticKind, MetadataValue, ResolvedShape, Severity, assemble,
    assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use rusty_smithy_smithplates as _;
use serde_json as _;
use tempfile as _;
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace example.schema\n";
const SCHEMA: &str = include_str!("../fixtures/traits/schema.smithy");

#[test_case(r#"@enum([{value:"x"}]) @default("y") string T
apply T @enum([{value:"y",documentation:Missing}])"#; "default enum missing last")]
#[test_case(r#"@enum([{value:"y",documentation:Missing}]) @default("y") string T
apply T @enum([{value:"x"}])"#; "default enum missing first")]
#[test_case(r#"@enum([{value:"y",documentation:Missing}]) @default("y") string T"#; "default with failed-only root enum")]
#[test_case(r#"@mixin @enum([{value:"x"}]) string M
apply M @enum([{value:"y",documentation:Missing}])
@trait string t with [M]
@t("y") string S"#; "inherited partial enum")]
#[test_case(r#"@mixin @enum([{value:"x"}]) string M
apply M @enum([{value:"y",documentation:Missing}])
@mixin string Middle with [M]
@trait string t with [Middle]
@t("y") string S"#; "transitive partial enum")]
#[test_case(r#"@mixin @enum([{value:"x"}]) string A
@mixin @enum([{value:"y",documentation:Missing}]) string B
@mixin string Middle with [A, B]
@trait string t with [Middle]
@t("y") string S"#; "failed enum masks earlier parent transitively")]
#[test_case(r#"@mixin @enum([{value:"x"}]) string A
@mixin @enum([{value:"y",documentation:Missing}]) string B
@trait string t with [A, B]
@t("y") string S"#; "failed enum masks earlier root parent")]
#[test_case(r#"@trait @enum([{value:"x"}]) string t
apply t @enum([{value:"y",documentation:Missing}])
@t("y") string S"#; "enum missing last")]
#[test_case(r#"@trait @enum([{value:"y",documentation:Missing}]) string t
apply t @enum([{value:"x"}])
@t("y") string S"#; "enum missing first")]
#[test_case(r#"@trait @length(min:2) list t { member: String }
@t(["x"]) string S
apply S @t([Missing])"#; "length missing last")]
#[test_case(r#"@trait @length(min:2) list t { member: String }
@t([Missing]) string S
apply S @t(["x"])"#; "length missing first")]
fn incomplete_array_reports_only_resolution(body: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(report.diagnostics.len(), 1, "{report:?}");
    assert!(
        matches!(&report.diagnostics[0].kind, DiagnosticKind::UnknownTraitValueTarget(id) if id == "example.schema#Missing")
    );
    assert_eq!(
        &source[report.diagnostics[0].primary.span.clone()],
        "Missing"
    );
    let fixed = parse_document(&source.replace("Missing", "String")).unwrap();
    drop(assemble(&[("schema", &fixed)]).unwrap());
}

#[test_case("structure S { @enum([{value:\"y\",documentation:Missing}]) v: Target = \"y\"\n}"; "default with failed-only member enum")]
#[test_case("@mixin structure M { @enum([{value:\"y\",documentation:Missing}]) v: Target }\n@trait structure t with [M] {}\n@t(v:\"y\") string S"; "inherited failed member enum")]
#[test_case("@mixin structure M { @enum([{value:\"x\"}]) v: Target }\n@trait structure t with [M] { @enum([{value:\"y\",documentation:Missing}]) v: Target }\n@t(v:\"y\") string S"; "local failed member enum")]
fn failed_member_enum_masks_target(body: &str) {
    let doc = parse_document(&format!(
        "{HEADER}@enum([{{value:\"x\"}}]) string Target\n{body}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(
        report.diagnostics[1..].iter().all(|d| matches!(&d.kind,
            DiagnosticKind::InvalidTraitTarget { trait_id, .. } if trait_id == "smithy.api#enum"
        )),
        "{report:?}"
    );
}

#[test_case("@enum([{value:\"x\"}])", "@enum([{value:\"x\"}]) string t with [M]"; "local override")]
#[test_case("@enum([{value:\"x\"}])", "string t with [M, Other]"; "later parent override")]
#[test_case("", "string t with [M, Other]"; "later parent overrides failed-only parent")]
fn complete_enum_overrides_partial_parent(retained: &str, consumer: &str) {
    let doc = parse_document(&format!(
        r#"{HEADER}@mixin {retained} string M
apply M @enum([{{value:"y",documentation:Missing}}])
@mixin @enum([{{value:"x"}}]) string Other
@trait {consumer}
@t("y") string S"#
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    assert!(
        matches!(&report.diagnostics[1].kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains("not a member of smithy.api#enum")),
        "{report:?}"
    );
}

#[test_case("union", "v:\"y\"", None; "unknown alternative")]
#[test_case("structure", "v:\"y\"", None; "unknown field")]
#[test_case("union", "a:1", Some("expected string"); "known alternative type")]
#[test_case("union", "a:1,v:1", Some("exactly one member"); "union cardinality")]
#[test_case("structure", "a:1,v:1", Some("expected string"); "known field type")]
fn incomplete_mixins_preserve_independent_checks(kind: &str, value: &str, reason: Option<&str>) {
    let doc = parse_document(&format!(
        "{HEADER}@trait {kind} t with [Missing] {{ a: String }}\n@t({value}) string S"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(reason.is_some()),
        "{report:?}"
    );
    assert!(
        matches!(&report.diagnostics[0].kind, DiagnosticKind::UnknownTarget(id) if id == "example.schema#Missing"),
        "{report:?}"
    );
    if let Some(expected) = reason {
        assert!(
            matches!(&report.diagnostics[1].kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains(expected)),
            "{report:?}"
        );
    }
}

#[test_case("example.schema#Root$v", 1; "possibly inherited member")]
#[test_case("example.schema#Absent$v", 2; "missing root")]
fn incomplete_member_id_ref(id: &str, findings: usize) {
    let doc = parse_document(&format!(
        "{HEADER}structure Root with [Missing] {{}}\n@trait @idRef(failWhenMissing:true) string t\n@t(\"{id}\") string S"
    )).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(report.diagnostics.len(), findings, "{report:?}");
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownTarget(_)
    ));
    if let Some(error) = report.diagnostics.get(1) {
        assert!(
            error.kind.to_string().contains("does not exist"),
            "{report:?}"
        );
    }
}

#[test_case(0, "first"; "first item")]
#[test_case(1, "second"; "first excess before final apply")]
#[test_case(2, "third"; "last item")]
fn merged_length_blames_first_excess(max: usize, source: &str) {
    let first = parse_document(&format!(
        "{HEADER}@trait @length(max:{max}) list t {{ member: String }}\n@t([\"x\"]) string S"
    ))
    .unwrap();
    let second = parse_document(&format!("{HEADER}apply S @t([\"y\"])")).unwrap();
    let third = parse_document(&format!("{HEADER}apply S @t([\"z\"])")).unwrap();
    let report =
        assemble_with_diagnostics(&[("first", &first), ("second", &second), ("third", &third)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        finding
            .kind
            .to_string()
            .contains(&format!("length max {max}, found 3"))
    );
    assert_eq!(finding.primary.source, source);
}

#[test_case("[Missing]", r#"apply S @t(["a"])"#, r#"apply S @t(["b"])"#, 3, "second"; "failed contribution first")]
#[test_case(r#"["a"]"#, r#"apply S @t(["b"])"#, "apply S @t([Missing])", 3, "second"; "failed contribution last")]
#[test_case(r#"["a"]"#, "apply S @t([Missing])", r#"apply S @t(["b"])"#, 3, "second"; "failed contribution first excess")]
#[test_case("[Missing, String]", "", "", 2, "first"; "failed contribution only")]
#[test_case("[]", "apply S @t([Missing, String])", "apply S @t([])", 2, "second"; "empty contributions own no items")]
fn failed_array_counts_toward_merged_max(
    first: &str,
    second: &str,
    third: &str,
    count: usize,
    excess: &str,
) {
    let first = parse_document(&format!(
        "{HEADER}@trait @length(max:1) list t {{ member: String }}\n@t({first}) string S"
    ))
    .unwrap();
    let second = parse_document(&format!("{HEADER}{second}")).unwrap();
    let third = parse_document(&format!("{HEADER}{third}")).unwrap();
    let report =
        assemble_with_diagnostics(&[("first", &first), ("second", &second), ("third", &third)]);
    let [resolution, length] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        resolution.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(
        matches!(&length.kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains(&format!("length max 1, found {count}"))),
        "{report:?}"
    );
    assert_eq!(length.primary.source, excess);
}

#[test_case("[Missing,42]", "false", "", 1, 1, None; "partial before scalar")]
#[test_case("false", "[Missing,42]", "", 1, 1, None; "partial after scalar")]
#[test_case("false", "[Missing,42]", "apply S @t([true])", 2, 1, Some(2); "later complete array")]
#[test_case("false", "[true]", "apply S @t([Missing,42])", 2, 2, Some(0); "earlier complete array")]
#[test_case("[true]", "false", "apply S @t([Missing,42])", 1, 2, Some(0); "retained array before scalar")]
#[test_case("[Missing,42]", "[true]", "apply S @t(false)", 1, 1, Some(2); "retained array after partial")]
fn mixed_array_evidence(
    first: &str,
    second: &str,
    extra: &str,
    conflicts: usize,
    partial: usize,
    complete: Option<usize>,
) {
    let source = format!(
        "{HEADER}@trait @length(max:1) list t {{ member: String }}\n@t({first}) string S\napply S @t({second})\n{extra}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    let mut errors = Vec::new();
    let mut found_conflicts = 0;
    let mut missing = 0;
    for finding in &report.diagnostics {
        match &finding.kind {
            DiagnosticKind::TraitConflict { .. } => found_conflicts += 1,
            DiagnosticKind::UnknownTraitValueTarget(_) => missing += 1,
            DiagnosticKind::InvalidTraitValue { reason, .. } => {
                errors.push((reason.as_str(), &source[finding.primary.span.clone()]));
            }
            _ => panic!("{report:?}"),
        }
    }
    assert_eq!(missing, 1);
    assert_eq!(found_conflicts, conflicts, "{report:?}");
    let count = 2 + usize::from(complete.is_some());
    assert_eq!(errors.len(), count + 1, "{report:?}");
    let check = |text: &str, annotation: &str| {
        assert!(
            errors
                .iter()
                .any(|(reason, span)| reason.contains(text) && *span == annotation),
            "{report:?}"
        );
    };
    check("$: expected list", "@t(false)");
    check(&format!("length max 1, found {count}"), "@t([Missing,42])");
    check(
        &format!("$[{partial}]: expected string"),
        "@t([Missing,42])",
    );
    if let Some(index) = complete {
        check(&format!("$[{index}]: expected string"), "@t([true])");
    }
}

#[test_case("[Missing, 42]", "", 1, "first"; "sibling in the same array")]
#[test_case("[Missing]", r#"apply S @t(["x",1])"#, 2, "second"; "missing before another contribution")]
#[test_case(r#"["x",1]"#, "apply S @t([Missing])", 1, "first"; "missing after a retained contribution")]
#[test_case(r#"["x"]"#, "apply S @t([Missing,42])", 2, "second"; "partial contribution appended")]
fn incomplete_array_preserves_max_and_type(first: &str, second: &str, index: usize, blame: &str) {
    let first = parse_document(&format!(
        "{HEADER}@trait @length(max:1) list t {{ member: String }}\n@t({first}) string S"
    ))
    .unwrap();
    let second = parse_document(&format!("{HEADER}{second}")).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [unresolved, length, wrong_type] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        unresolved.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(
        length.kind.to_string().contains("length max 1"),
        "{report:?}"
    );
    assert!(
        wrong_type
            .kind
            .to_string()
            .contains(&format!("$[{index}]: expected string")),
        "{report:?}"
    );
    assert_eq!(wrong_type.primary.source, blame);
}

#[test_case(
    "structure Item { @required absent: String, wrong: String }\n@trait list t { member: Item }",
    "[{absent:Missing,wrong:42}]", &["$[0].wrong: expected string"];
    "required field in list item"
)]
#[test_case(
    "@length(max:1) list Items { member: String }\n@trait structure t { items: Items }",
    "items:[Missing,42]", &["$.items: smithy.api#length max 1", "$.items[1]: expected string"];
    "nested array in structure shorthand"
)]
#[test_case(
    "@trait map t { key: String, value: String }",
    "absent:Missing,wrong:42", &[r#"$["wrong"]: expected string"#];
    "map value"
)]
#[test_case(
    "@trait @uniqueItems list t { member: String }",
    r#"[Missing,"x","x"]"#, &["$[2]: duplicate item"];
    "duplicate resolved siblings"
)]
#[test_case(
    "@trait @sparse @uniqueItems list t { member: String }",
    "[Missing,null]", &["smithy.api#uniqueItems conflicts with smithy.api#sparse"];
    "unresolved item is not a duplicate of null"
)]
#[test_case(
    "@trait @length(min:2) list t { member: String }",
    "[Missing]", &["$: smithy.api#length min 2, found 1"];
    "length minimum uses the original element count"
)]
fn incomplete_nodes_check_resolved_siblings(definition: &str, value: &str, reasons: &[&str]) {
    let doc = parse_document(&format!("{HEADER}{definition}\n@t({value}) string S")).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(report.diagnostics.len(), reasons.len() + 1, "{report:?}");
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    for (finding, reason) in report.diagnostics[1..].iter().zip(reasons) {
        assert!(finding.kind.to_string().contains(reason), "{report:?}");
    }
}

#[test]
fn incomplete_outer_array_preserves_nested_length() {
    let first = parse_document(&format!(
        "{HEADER}@length(max:1) list Inner {{ member: String }}\n\
         @trait @length(max:1) list t {{ member: Inner }}\n@t([Missing]) string S"
    ))
    .unwrap();
    let second = parse_document(&format!(r#"{HEADER}apply S @t([["a","b"]])"#)).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [resolution, outer, inner] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        resolution.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    for (finding, path) in [(outer, "$"), (inner, "$[1]")] {
        assert!(
            matches!(&finding.kind, DiagnosticKind::InvalidTraitValue { reason, .. }
                if reason == &format!("{path}: smithy.api#length max 1, found 2")),
            "{report:?}"
        );
        assert_eq!(finding.primary.source, "second");
    }
}

#[test_case("", "structure t { @length(max:Missing) v: Target }", false; "member masks target")]
#[test_case(
    "@mixin structure A { @length(max:1) v: Target }\n@mixin structure B { @length(max:Missing) v: Target }\n@mixin structure Middle with [A, B] {}",
    "structure t with [Middle] {}", false;
    "inherited failure masks earlier parent and target"
)]
#[test_case(
    "@mixin structure A { @length(max:1) v: Target }",
    "structure t with [A] { @length(max:Missing) v: Target }", false;
    "local failure masks parent and target"
)]
#[test_case(
    "@mixin structure A { @length(max:Missing) v: Target }\n@mixin structure B { @length(max:1) v: Target }",
    "structure t with [A, B] {}", true;
    "later complete parent restores constraint"
)]
#[test_case(
    "@mixin structure A { @length(max:Missing) v: Target }",
    "structure t with [A] { @length(max:1) v: Target }", true;
    "complete local application restores constraint"
)]
fn unresolved_length_preserves_override(parents: &str, definition: &str, enforces_length: bool) {
    let doc = parse_document(&format!(
        "{HEADER}@length(max:2) string Target\n{parents}\n@trait {definition}\n@t(v:\"wide\") string S"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(enforces_length),
        "{report:?}"
    );
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    if enforces_length {
        assert!(
            report.diagnostics[1]
                .kind
                .to_string()
                .contains("$.v: smithy.api#length max 1"),
            "{report:?}"
        );
    }
}

#[test_case(r#"@pattern("^x$")"#, "@pattern(Missing)", "wide"; "pattern")]
#[test_case("@idRef(failWhenMissing:true)", "@idRef(failWhenMissing:Missing)", "not a shape ID"; "idRef")]
fn unresolved_member_constraint_masks_target(target: &str, member: &str, value: &str) {
    let doc = parse_document(&format!(
        "{HEADER}{target} string Target\n@trait structure t {{ {member} v: Target }}\n@t(v:\"{value}\") string S"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        diagnostic.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
}

#[test_case(
    "@mixin @range(min:1) integer M\n@trait integer t with [M, Missing]",
    "-1", false; "later missing root parent"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@trait integer t with [Missing, M]",
    "-1", true; "later known root parent"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@trait @range(min:1) integer t with [M, Missing]",
    "-1", true; "local root constraint"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@mixin integer Middle with [M, Missing]\n@trait integer t with [Middle]",
    "-1", false; "transitive incomplete root constraint"
)]
#[test_case(
    "@mixin structure M { @range(min:1) v: Integer }\n@trait structure t with [M, Missing] {}",
    "v:-1", false; "later missing member parent"
)]
#[test_case(
    "@mixin structure M { @range(min:1) v: Integer }\n@trait structure t with [Missing, M] {}",
    "v:-1", true; "later known member parent"
)]
#[test_case(
    "@mixin structure M { @range(min:1) v: Integer }\n@trait structure t with [M, Missing] { @range(min:1) v: Integer }",
    "v:-1", true; "local member constraint"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@mixin(localTraits:[Missing]) @range(min:-1) integer N\n@trait integer t with [M, N]",
    "-1", false; "unresolved later root marker"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@mixin(localTraits:[Missing]) @range(min:-1) integer N\n@trait integer t with [N, M]",
    "-1", true; "known root parent settles unresolved marker"
)]
#[test_case(
    "@mixin structure M { @range(min:1) v: Integer }\n@mixin(localTraits:[Missing]) structure N { @range(min:-1) v: Integer }\n@mixin structure Middle with [M, N] {}\n@trait structure t with [Middle] {}",
    "v:-1", false; "unresolved later member marker through a mixin"
)]
#[test_case(
    "@mixin structure M { @range(min:1) v: Integer }\n@mixin(localTraits:[Missing]) structure N { @range(min:-1) v: Integer }\n@trait structure t with [M, N] { @range(min:1) v: Integer }",
    "v:-1", true; "local member constraint settles unresolved marker"
)]
#[test_case(
    "@mixin @range(min:1) integer M\n@mixin(localTraits:[range]) @range(min:Missing) integer N\n@trait integer t with [M, N]",
    "-1", true; "known exclusion of an unresolved trait leaves earlier parent settled"
)]
fn incomplete_mixins_preserve_settled_constraints(
    definition: &str,
    value: &str,
    checks_range: bool,
) {
    let doc = parse_document(&format!("{HEADER}{definition}\n@t({value}) string S")).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(checks_range),
        "{report:?}"
    );
    let missing = &report.diagnostics[0].kind;
    assert!(
        if definition.contains("localTraits") {
            matches!(missing, DiagnosticKind::UnknownTraitValueTarget(id) if id == "example.schema#Missing")
        } else {
            matches!(missing, DiagnosticKind::UnknownTarget(id) if id == "example.schema#Missing")
        },
        "{report:?}"
    );
    if checks_range {
        assert!(
            report.diagnostics[1]
                .kind
                .to_string()
                .contains("range min 1"),
            "{report:?}"
        );
    }
}

#[test_case("@trait list t with [Missing] { member: String }", "[null]", None; "missing list mixin")]
#[test_case(
    "@mixin list Base { member: String }\n@trait list t with [Base, Missing] {}",
    "[null,42]", Some("$[1]: expected string"); "missing list mixin with known member"
)]
#[test_case(
    "@trait @sparse(Missing) list t { member: String }", "[null,42]", Some("$[1]: expected string");
    "unresolved list sparse marker"
)]
#[test_case(
    "@trait map t with [Missing] { key: String, value: String }",
    "absent:null,wrong:42", Some(r#"$["wrong"]: expected string"#); "missing map mixin"
)]
#[test_case(
    "@trait @sparse(Missing) map t { key: String, value: String }",
    "absent:null,wrong:42", Some(r#"$["wrong"]: expected string"#); "unresolved map sparse marker"
)]
#[test_case(
    "@mixin @sparse(Missing) list Base { member: String }\n@trait list t with [Base] {}",
    "[null,42]", Some("$[1]: expected string"); "inherited unresolved sparse marker"
)]
fn unresolved_sparsity_preserves_nonnull_checks(
    definition: &str,
    value: &str,
    reason: Option<&str>,
) {
    let doc = parse_document(&format!("{HEADER}{definition}\n@t({value}) string S")).unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(reason.is_some()),
        "{report:?}"
    );
    let missing = &report.diagnostics[0].kind;
    assert!(matches!(
        missing,
        DiagnosticKind::UnknownTarget(id) | DiagnosticKind::UnknownTraitValueTarget(id)
            if id == "example.schema#Missing"
    ));
    if let Some(reason) = reason {
        assert!(
            report.diagnostics[1].kind.to_string().contains(reason),
            "{report:?}"
        );
    }
}

#[test_case("range(min:Missing,max:128)", "byte", "1", Some("128 does not fit byte"); "out of type range")]
#[test_case("length(min:Missing,max:-1)", "string", "\"x\"", Some("max must be nonnegative"); "negative length")]
#[test_case("range(min:-129,max:Missing)", "byte", "1", Some("-129 does not fit byte"); "out of type minimum")]
#[test_case("length(min:Missing,max:1)", "string", "\"wide\"", None; "usable length comparison deferred")]
#[test_case("range(min:2,max:Missing)", "byte", "1", None; "usable range comparison deferred")]
fn incomplete_bounds_still_check_the_known_peer(
    annotation: &str,
    kind: &str,
    wire: &str,
    reason: Option<&str>,
) {
    let source =
        format!("{HEADER}@t({wire}) string A\n@trait @{annotation} {kind} t\n@t({wire}) string Z");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("bounds", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(reason.is_some()),
        "{report:?}"
    );
    assert!(matches!(
        &report.diagnostics[0].kind,
        DiagnosticKind::UnknownTraitValueTarget(id) if id == "example.schema#Missing"
    ));
    if let Some(reason) = reason {
        let finding = &report.diagnostics[1];
        assert_eq!(
            &source[finding.primary.span.clone()],
            format!("@{annotation}")
        );
        assert!(finding.kind.to_string().contains(reason), "{report:?}");
    }
}

#[test_case(2, 1, "@trait @range(min:{min}) integer t", "t", "1", "false"; "restrictive root first")]
#[test_case(1, 2, "@trait @range(min:{min}) integer t", "t", "1", "false"; "permissive root first")]
#[test_case(
    2, 1, "@mixin @range(min:{min}) integer M\n@trait integer t with [M]", "M", "1", "false";
    "inherited root dispute"
)]
#[test_case(
    1, 2,
    "@range(min:3) integer Target\n@mixin structure M { @range(min:{min}) v: Target }\n@trait structure t with [M] {}",
    "M$v", "v:1", "v:false"; "inherited member dispute masks target"
)]
#[test_case(
    2, 1, "@range(min:3) integer Target\n@trait structure t { @range(min:{min}) v: Target }",
    "t$v", "v:1", "v:false"; "local member dispute masks target"
)]
fn disputed_constraints_preserve_independent_type_checks(
    first: i32,
    second: i32,
    definition: &str,
    target: &str,
    wire: &str,
    invalid_wire: &str,
) {
    let definition = definition.replace("{min}", &first.to_string());
    let doc = parse_document(&format!(
        "{HEADER}{definition}\napply {target} @range(min:{second})\n@t({wire}) string S\n@t({invalid_wire}) string Invalid"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("schema", &doc)]);
    let [conflict, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(
        matches!(&conflict.kind, DiagnosticKind::TraitConflict { trait_id, .. }
        if trait_id == "smithy.api#range")
    );
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { target, reason, .. }
        if target == "example.schema#Invalid" && reason.contains("expected integer"))
    );
}

#[test_case(false, "@trait @range(min:Missing,max:128) byte t\n@t(1) string S", "apply t @range(min:2)", "128 does not fit byte"; "partial range first")]
#[test_case(true, "@trait @range(min:Missing,max:128) byte t\n@t(1) string S", "apply t @range(min:2)", "128 does not fit byte"; "partial range last")]
#[test_case(false, "@mixin structure M { @length(min:Missing,max:-1) v: String }\n@trait structure t with [M] {}\n@t(v:\"x\") string S", "apply M$v @length(min:2)", "max must be nonnegative"; "partial inherited length first")]
#[test_case(true, "@mixin structure M { @length(min:Missing,max:-1) v: String }\n@trait structure t with [M] {}\n@t(v:\"x\") string S", "apply M$v @length(min:2)", "max must be nonnegative"; "partial inherited length last")]
#[test_case(false, "@trait structure t { a: String b: Integer }\n@t(a:Missing,b:false) string S", r#"apply S @t(a:"ok",b:1)"#, "$.b: expected integer"; "partial user trait first")]
#[test_case(true, "@trait structure t { a: String b: Integer }\n@t(a:Missing,b:false) string S", r#"apply S @t(a:"ok",b:1)"#, "$.b: expected integer"; "partial user trait last")]
#[test_case(false, "@trait(conflicts:[Missing,42]) structure t {}", r#"apply t @trait(conflicts:["example.schema#x","example.schema#y"])"#, "$.conflicts[1]: expected string"; "partial relationship first")]
#[test_case(true, "@trait(conflicts:[Missing,42]) structure t {}", r#"apply t @trait(conflicts:["example.schema#x","example.schema#y"])"#, "$.conflicts[1]: expected string"; "partial relationship last")]
fn disputed_partial_values(apply_first: bool, definition: &str, application: &str, expected: &str) {
    let report = assemble_schema_pair(apply_first, definition, application);
    let [first, second, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    let (missing, conflict) = if apply_first {
        (second, first)
    } else {
        (first, second)
    };
    assert!(
        matches!(&missing.kind, DiagnosticKind::UnknownTraitValueTarget(id) if id == "example.schema#Missing")
    );
    assert!(matches!(
        conflict.kind,
        DiagnosticKind::TraitConflict { .. }
    ));
    assert_eq!(invalid.primary.source, "schema");
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains(expected)),
        "{report:?}"
    );
}

#[test_case(false, r#"@trait @documentation("ok") string t"#, "apply t @documentation(false)", "\"x\"", &["expected string"]; "malformed prelude last")]
#[test_case(true, r#"@trait @documentation("ok") string t"#, "apply t @documentation(false)", "\"x\"", &["expected string"]; "malformed prelude first")]
#[test_case(false, "@trait structure t {}", "apply t @trait(false)", "{}", &["expected structure"]; "invalid relationship last")]
#[test_case(true, "@trait structure t {}", "apply t @trait(false)", "{}", &["expected structure"]; "invalid relationship first")]
#[test_case(false, "@trait structure t {}", r#"apply t @trait(conflicts:["example.schema#x",42])"#, "{}", &["$.conflicts[1]: expected string"]; "complete relationship array last")]
#[test_case(true, "@trait structure t {}", r#"apply t @trait(conflicts:["example.schema#x",42])"#, "{}", &["$.conflicts[1]: expected string"]; "complete relationship array first")]
#[test_case(false, "@trait string t", "apply S @t(false)", "\"ok\"", &["expected string"]; "invalid user value last")]
#[test_case(true, "@trait string t", "apply S @t(false)", "\"ok\"", &["expected string"]; "invalid user value first")]
#[test_case(false, "@trait enum t { @enumValue(\"x\") X\n}\n@t(false) string Bad", "apply t$X @enumValue(\"y\")", "\"y\"", &["expected enum"]; "string wire first")]
#[test_case(true, "@trait enum t { @enumValue(\"x\") X\n}\n@t(false) string Bad", "apply t$X @enumValue(\"y\")", "\"y\"", &["expected enum"]; "string wire last")]
#[test_case(false, "@mixin intEnum M { X = 1\n}\n@trait intEnum t with [M] {}\n@t(false) string Bad", "apply M$X @enumValue(2)", "2", &["expected intEnum"]; "inherited integer wire first")]
#[test_case(true, "@mixin intEnum M { X = 1\n}\n@trait intEnum t with [M] {}\n@t(false) string Bad", "apply M$X @enumValue(2)", "2", &["expected intEnum"]; "inherited integer wire last")]
#[test_case(false, "@trait structure t { @required a: String }", "apply t$a @required(false)", "{}", &["expected structure"]; "required first")]
#[test_case(true, "@trait structure t { @required a: String }", "apply t$a @required(false)", "{}", &["expected structure"]; "required last")]
#[test_case(false, "@mixin structure M { @required a: Document }\n@trait structure t with [M] {}", "apply M$a @required(false)", "a:null", &["expected structure"]; "inherited required first")]
#[test_case(true, "@mixin structure M { @required a: Document }\n@trait structure t with [M] {}", "apply M$a @required(false)", "a:null", &["expected structure"]; "inherited required last")]
#[test_case(false, "@mixin @sparse list M { member: String }\n@trait list t with [M] {}", "apply M @sparse(false)", "[null,42]", &["expected string", "expected structure"]; "inherited sparse first")]
#[test_case(true, "@mixin @sparse list M { member: String }\n@trait list t with [M] {}", "apply M @sparse(false)", "[null,42]", &["expected structure", "expected string"]; "inherited sparse last")]
#[test_case(false, "@trait @uniqueItems list t { member: String }", "apply t @uniqueItems(false)", "[\"x\",\"x\"]", &["expected structure"]; "unique first")]
#[test_case(true, "@trait @uniqueItems list t { member: String }", "apply t @uniqueItems(false)", "[\"x\",\"x\"]", &["expected structure"]; "unique last")]
#[test_case(false, "@mixin @range(min:2) integer M\n@trait integer t with [M]", "apply M @mixin(localTraits:[range])", "1", &[]; "exported constraint first")]
#[test_case(true, "@mixin @range(min:2) integer M\n@trait integer t with [M]", "apply M @mixin(localTraits:[range])", "1", &[]; "excluded constraint first")]
#[test_case(false, "@mixin @range(min:2) @documentation(\"doc\") integer M\n@trait integer t with [M]", "apply M @mixin(localTraits:[documentation])", "1", &["range min 2"]; "unrelated exclusion last")]
#[test_case(true, "@mixin @range(min:2) @documentation(\"doc\") integer M\n@trait integer t with [M]", "apply M @mixin(localTraits:[documentation])", "1", &["range min 2"]; "unrelated exclusion first")]
#[test_case(false, "@trait @pattern(\"^x$\") @length(min:2) string t", "apply t @pattern(\"^y$\")", "\"y\"", &["length min 2"]; "disputed pattern first")]
#[test_case(true, "@trait @pattern(\"^x$\") @length(min:2) string t", "apply t @pattern(\"^y$\")", "\"y\"", &["length min 2"]; "disputed pattern last")]
#[test_case(false, "@trait @idRef(failWhenMissing:true) string t", "apply t @idRef", "\"example.schema#Absent\"", &[]; "strict reference first")]
#[test_case(true, "@trait @idRef(failWhenMissing:true) string t", "apply t @idRef", "\"example.schema#Absent\"", &[]; "strict reference last")]
fn disputed_schema_inputs(
    apply_first: bool,
    definition: &str,
    application: &str,
    wire: &str,
    reasons: &[&str],
) {
    let report = assemble_schema_pair(
        apply_first,
        &format!("{definition}\n@t({wire}) string S"),
        application,
    );
    let mut findings = report.diagnostics.iter();
    let conflict = findings.next().unwrap();
    assert!(
        matches!(conflict.kind, DiagnosticKind::TraitConflict { .. }),
        "{report:?}"
    );
    assert_eq!(
        conflict.primary.source,
        if apply_first { "schema" } else { "apply" }
    );
    assert_eq!(
        conflict.related.as_ref().unwrap().source,
        if apply_first { "apply" } else { "schema" }
    );
    assert_eq!(findings.len(), reasons.len(), "{report:?}");
    for (finding, expected) in findings.zip(reasons) {
        assert!(
            matches!(&finding.kind, DiagnosticKind::InvalidTraitValue { reason, .. } if reason.contains(expected)),
            "{report:?}"
        );
    }
}

#[test_case(false, "@mixin structure M { @required a: String }\n@trait structure t with [M] {}", "apply M$a @required(Missing)", "{}", None; "partial required last")]
#[test_case(true, "@mixin structure M { @required a: String }\n@trait structure t with [M] {}", "apply M$a @required(Missing)", "{}", None; "partial required first")]
#[test_case(false, "@mixin structure M { @required a: String }\n@trait structure t with [M] { @required a: String }", "apply M$a @required(Missing)", "{}", Some("missing required member a"); "local marker overrides partial last")]
#[test_case(true, "@mixin structure M { @required a: String }\n@trait structure t with [M] { @required a: String }", "apply M$a @required(Missing)", "{}", Some("missing required member a"); "local marker overrides partial first")]
#[test_case(false, "@trait @range(min:2) byte t", "apply t @range(min:Missing)", "1", None; "unknown minimum last")]
#[test_case(true, "@trait @range(min:2) byte t", "apply t @range(min:Missing)", "1", None; "unknown minimum first")]
fn partial_schema_markers(
    apply_first: bool,
    definition: &str,
    application: &str,
    wire: &str,
    independent: Option<&str>,
) {
    let report = assemble_schema_pair(
        apply_first,
        &format!("{definition}\n@t({wire}) string S"),
        application,
    );
    assert_eq!(
        report.diagnostics.len(),
        1 + usize::from(independent.is_some()),
        "{report:?}"
    );
    assert!(
        matches!(&report.diagnostics[0].kind, DiagnosticKind::UnknownTraitValueTarget(id) if id == "example.schema#Missing")
    );
    if let Some(expected) = independent {
        assert!(
            report.diagnostics[1].kind.to_string().contains(expected),
            "{report:?}"
        );
    }
}

#[test_case(false; "partial exclusions last")]
#[test_case(true; "partial exclusions first")]
fn conflicting_partial_exclusions_defer_range(apply_first: bool) {
    let report = assemble_schema_pair(
        apply_first,
        "@mixin @range(min:2) integer M\n@trait integer t with [M]\n@t(1) string S",
        "apply M @mixin(localTraits:[Missing])",
    );
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    let (missing, conflict) = if apply_first {
        (first, second)
    } else {
        (second, first)
    };
    assert!(matches!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(matches!(
        conflict.kind,
        DiagnosticKind::TraitConflict { .. }
    ));
}

#[test_case("5", "1"; "decreasing maximum")]
#[test_case("1", "5"; "increasing maximum")]
fn partial_ranges_conflict(first: &str, second: &str) {
    let report = assemble_schema_pair(
        false,
        &format!("@trait @range(min:Missing,max:{first}) integer t"),
        &format!("apply t @range(min:Missing,max:{second})"),
    );
    let [a, conflict, b] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(a.kind, DiagnosticKind::UnknownTraitValueTarget(_)));
    assert!(matches!(b.kind, DiagnosticKind::UnknownTraitValueTarget(_)));
    assert!(matches!(
        conflict.kind,
        DiagnosticKind::TraitConflict { .. }
    ));
    assert_eq!(conflict.related.as_ref().unwrap().source, "schema");
}

#[test_case(""; "lazy marker")]
#[test_case("@mixin"; "early marker")]
fn partial_relationship_checks_resolved_elements(extra: &str) {
    let report = assemble_schema_pair(
        false,
        &format!("{extra} @trait(conflicts:[Missing,42]) structure t {{}}"),
        "",
    );
    let [missing, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { reason, .. }
        if reason.contains("$.conflicts[1]: expected string")),
        "{report:?}"
    );
}

#[test_case("1e0", false; "numeric equality")]
#[test_case("1", true; "integer and decimal differ")]
#[test_case("2", true; "later settled sibling differs")]
#[test_case("1,2", true; "nested array length differs")]
fn nested_partial_evidence(last: &str, conflict: bool) {
    let report = assemble_schema_pair(
        false,
        "@trait document t\n@t(v:[{a:Missing,b:Missing}]) string S",
        &format!("apply S @t(v:[{{a:Missing,b:[1.0]}}])\napply S @t(v:[{{a:Missing,b:[{last}]}}])"),
    );
    let mut findings = report
        .diagnostics
        .iter()
        .filter(|d| !matches!(d.kind, DiagnosticKind::UnknownTraitValueTarget(_)));
    assert_eq!(
        findings.next().map(|d| {
            assert!(
                matches!(d.kind, DiagnosticKind::TraitConflict { .. }),
                "{report:?}"
            );
            d.related.as_ref().unwrap().source.as_str()
        }),
        conflict.then_some("apply"),
        "{report:?}"
    );
    assert!(findings.next().is_none());
}

#[test_case(false; "invalid complete wire first")]
#[test_case(true; "invalid partial wire first")]
fn rejected_wire_does_not_settle_partial_paths(apply_first: bool) {
    let report = assemble_schema_pair(
        apply_first,
        "enum E { A = 1\n}",
        "apply E$A @enumValue([Missing])",
    );
    let findings = &report.diagnostics;
    assert_eq!(findings.len(), 3, "{findings:?}");
    let mut wires: Vec<_> = findings
        .iter()
        .filter_map(|d| {
            matches!(
                d.kind,
                DiagnosticKind::InvalidEnumValue(_, "nonempty string")
            )
            .then_some(d.primary.source.as_str())
        })
        .collect();
    wires.sort_unstable();
    assert_eq!(wires, ["apply", "schema"]);
    assert!(findings.iter().any(
        |d| d.kind == DiagnosticKind::UnknownTraitValueTarget("example.schema#Missing".into())
    ));
}

#[test_case(false, "enum", "", "nonempty string"; "string alone declaration first")]
#[test_case(true, "enum", "", "nonempty string"; "string alone apply first")]
#[test_case(false, "intEnum", "", "signed 32-bit integer"; "integer alone declaration first")]
#[test_case(true, "intEnum", "", "signed 32-bit integer"; "integer alone apply first")]
#[test_case(false, "enum", " = \"ok\"", "nonempty string"; "string assignment first")]
#[test_case(true, "enum", " = \"ok\"", "nonempty string"; "string assignment last")]
#[test_case(false, "intEnum", " = 1", "signed 32-bit integer"; "integer assignment first")]
#[test_case(true, "intEnum", " = 1", "signed 32-bit integer"; "integer assignment last")]
fn partial_enum_wire(apply_first: bool, kind: &str, assignment: &str, expected: &'static str) {
    let application = "apply E$A @enumValue([Missing])";
    let report = assemble_schema_pair(
        apply_first,
        &format!("{kind} E {{ A{assignment}\n}}"),
        application,
    );
    let findings = &report.diagnostics;
    assert_eq!(
        findings.len(),
        2 + usize::from(!assignment.is_empty()),
        "{findings:?}"
    );
    assert!(findings.iter().any(
        |d| d.kind == DiagnosticKind::UnknownTraitValueTarget("example.schema#Missing".into())
    ));
    let invalid = findings
        .iter()
        .find(|d| d.kind == DiagnosticKind::InvalidEnumValue("example.schema#E$A".into(), expected))
        .unwrap();
    assert_eq!(invalid.primary.source, "apply");
    assert_eq!(
        &format!("{HEADER}{application}")[invalid.primary.span.clone()],
        "@enumValue([Missing])"
    );
    if !assignment.is_empty() {
        assert!(findings.iter().any(|d| d.kind
            == DiagnosticKind::TraitConflict {
                target: "example.schema#E$A".into(),
                trait_id: "smithy.api#enumValue".into(),
            }));
    }
}

#[test_case(false, "structure M { a: String }", "apply M$a @mixin(localTraits:[Missing])"; "member declaration first")]
#[test_case(true, "structure M { a: String }", "apply M$a @mixin(localTraits:[Missing])"; "member apply first")]
#[test_case(false, "structure M { @mixin(localTraits:[Missing]) a: String }", ""; "member annotation")]
#[test_case(true, "structure M { a: String }", "apply M$a @mixin(Missing)"; "placement independent of root")]
fn partial_mixin_placement(apply_first: bool, definition: &str, application: &str) {
    let report = assemble_schema_pair(apply_first, definition, application);
    let [placement, unknown] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTraitValueTarget("example.schema#Missing".into())
    );
    assert_eq!(
        placement.kind,
        DiagnosticKind::InvalidMixinTrait {
            target: "example.schema#M$a".into(),
            reason: "@mixin can only be applied to root shapes".into(),
        }
    );
    assert_eq!(
        placement.primary.source,
        if application.is_empty() {
            "schema"
        } else {
            "apply"
        }
    );
}

#[test_case(false, "structure M {}", r#"apply M @mixin(localTraits:[Missing,"smithy.api#mixin"])"#; "direct partial marker last")]
#[test_case(true, "structure M {}", r#"apply M @mixin(localTraits:[Missing,"smithy.api#mixin"])"#; "direct partial marker first")]
#[test_case(false, r#"@mixin(localTraits:[Missing,"smithy.api#mixin"]) structure M {}"#, ""; "direct partial marker inline")]
#[test_case(false, "enum E { A }", "apply E$A @enumValue(Missing)"; "unknown string wire")]
#[test_case(true, "intEnum E { A = 1\n}", "apply E$A @enumValue(Missing)"; "unknown integer wire")]
#[test_case(true, "string S", "apply S @default(Missing)"; "unknown default")]
#[test_case(false, "string S", "apply S @idRef(selector: Missing)"; "unresolved selector")]
#[test_case(false, "string S", r#"apply S @enum([{name: Missing, value: "a"}, {value: "b"}])"#; "unresolved enum name")]
fn partial_builtin_only_reports_resolution(apply_first: bool, definition: &str, application: &str) {
    let report = assemble_schema_pair(apply_first, definition, application);
    let [unknown] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTraitValueTarget("example.schema#Missing".into())
    );
}

#[test_case(false, "@default(\"ok\") string S", "apply S @default([Missing])", DiagnosticKind::InvalidDefaultValue("example.schema#S".into()); "partial default last")]
#[test_case(true, "@default(\"ok\") string S", "apply S @default([Missing])", DiagnosticKind::InvalidDefaultValue("example.schema#S".into()); "partial default first")]
#[test_case(false, "structure S { a: Integer = 1\n}", "apply S$a @default(false)", DiagnosticKind::InvalidDefaultValue("example.schema#S$a".into()); "invalid member default last")]
#[test_case(true, "structure S { a: Integer = 1\n}", "apply S$a @default(false)", DiagnosticKind::InvalidDefaultValue("example.schema#S$a".into()); "invalid member default first")]
#[test_case(false, "@mixin operation O {}", "apply O @mixin([Missing])", DiagnosticKind::InvalidOperationMixin("example.schema#O".into()); "partial operation marker last")]
#[test_case(true, "@mixin operation O {}", "apply O @mixin([Missing])", DiagnosticKind::InvalidOperationMixin("example.schema#O".into()); "partial operation marker first")]
#[test_case(false, "@mixin structure M {}", "apply M @mixin(false)", DiagnosticKind::InvalidMixinTrait { target:"example.schema#M".into(), reason:"expected an object".into() }; "invalid marker last")]
#[test_case(true, "@mixin structure M {}", "apply M @mixin(false)", DiagnosticKind::InvalidMixinTrait { target:"example.schema#M".into(), reason:"expected an object".into() }; "invalid marker first")]
fn disputed_builtin_root(
    apply_first: bool,
    definition: &str,
    application: &str,
    expected: DiagnosticKind,
) {
    let report = assemble_schema_pair(apply_first, definition, application);
    let findings = &report.diagnostics;
    assert_eq!(
        findings.len(),
        2 + usize::from(application.contains("Missing")),
        "{findings:?}"
    );
    assert!(
        findings
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::TraitConflict { .. }))
    );
    let invalid = findings.iter().find(move |d| d.kind == expected).unwrap();
    assert_eq!(invalid.primary.source, "apply");
    assert_eq!(
        &format!("{HEADER}{application}")[invalid.primary.span.clone()],
        &application[application.find('@').unwrap()..]
    );
}

#[test_case("structure S {}", "apply S @default(Missing)", &DiagnosticKind::InvalidDefaultTarget("example.schema#S".into()); "aggregate default placement")]
#[test_case("union S { a: String }", "apply S$a @default([Missing])", &DiagnosticKind::InvalidDefaultTarget("example.schema#S$a".into()); "union member default placement")]
#[test_case("string S", "apply S @enumValue(Missing)", &DiagnosticKind::InvalidEnumValueTarget("example.schema#S".into()); "unknown wire misplaced")]
#[test_case("structure S { a: String }", "apply S$a @enumValue([Missing])", &DiagnosticKind::InvalidEnumValueTarget("example.schema#S$a".into()); "known wire misplaced")]
fn partial_builtin_placement(definition: &str, application: &str, expected: &DiagnosticKind) {
    let report = assemble_schema_pair(false, definition, application);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    assert!(report.diagnostics.iter().any(|d| &d.kind == expected));
    assert!(report.diagnostics.iter().any(
        |d| d.kind == DiagnosticKind::UnknownTraitValueTarget("example.schema#Missing".into())
    ));
}

fn assemble_schema_pair(apply_first: bool, definition: &str, application: &str) -> AssemblyReport {
    let schema = parse_document(&format!("{HEADER}{definition}")).unwrap();
    let applied = parse_document(&format!("{HEADER}{application}")).unwrap();
    let mut files = [("schema", &schema), ("apply", &applied)];
    if apply_first {
        files.reverse();
    }
    assemble_with_diagnostics(&files)
}

#[test_case(0, "first", "@records([Missing])"; "first excess is unresolved")]
#[test_case(1, "second", r#"@records(["a"])"#; "first excess is in a later apply")]
fn partial_trait_uses_first_application_order_and_excess_location(
    max: usize,
    file: &str,
    span: &str,
) {
    let first = format!(
        "{HEADER}@trait @length(max:{max}) list records {{ member: String }}\n@trait boolean flag\n@records([Missing])\n@flag(1)\nstring S"
    );
    let second = format!("{HEADER}apply S @records([\"a\"])");
    let first_doc = parse_document(&first).unwrap();
    let second_doc = parse_document(&second).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first_doc), ("second", &second_doc)]);
    let [unresolved, length, flag] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        unresolved.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert!(
        length
            .kind
            .to_string()
            .contains(&format!("length max {max}, found 2")),
        "{report:?}"
    );
    assert!(
        flag.kind.to_string().contains("expected boolean"),
        "{report:?}"
    );
    assert_eq!(length.primary.source, file);
    let content = if file == "first" { &first } else { &second };
    assert_eq!(&content[length.primary.span.clone()], span);
}

#[test_case("documentation", "tags"; "early local trait")]
#[test_case("tags", "documentation"; "deferred trait")]
fn preserves_both_mixin_application_origins(local: &str, other: &str) {
    let root = parse_document(&format!(
        "{HEADER}@mixin(localTraits: [{local}]) structure M {{}}"
    ))
    .unwrap();
    let early = parse_document(&format!("{HEADER}apply M @{local}(1)")).unwrap();
    let late = parse_document(&format!("{HEADER}apply M @{other}(1)")).unwrap();
    let report = assemble_with_diagnostics(&[("root", &root), ("early", &early), ("late", &late)]);
    let mut sources = report
        .diagnostics
        .iter()
        .filter_map(|d| {
            matches!(d.kind, DiagnosticKind::InvalidTraitValue { .. })
                .then_some(d.primary.source.as_str())
        })
        .collect::<Vec<_>>();
    sources.sort_unstable();
    assert_eq!(sources, ["early", "late"], "{report:?}");
}

#[test]
fn promoted_mixin_traits_preserve_first_and_conflicting_sites() {
    let first = format!(
        "{HEADER}@trait string label\n@mixin(localTraits: [documentation])\n@documentation(42)\n@label(\"first\") structure M {{}}"
    );
    let mut extra = HEADER.to_owned();
    for index in 0..9 {
        writeln!(extra, "@trait structure t{index} {{}}\napply M @t{index}").unwrap();
    }
    extra.push_str("apply M @label(\"first\")");
    let last = format!("{HEADER}apply M @label(\"last\")");
    let root = parse_document(&first).unwrap();
    let more = parse_document(&extra).unwrap();
    let conflict = parse_document(&last).unwrap();
    let report =
        assemble_with_diagnostics(&[("root", &root), ("more", &more), ("last", &conflict)]);
    let [duplicate, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        duplicate.kind,
        DiagnosticKind::TraitConflict { .. }
    ));
    assert_eq!(duplicate.primary.source, "last");
    assert_eq!(&last[duplicate.primary.span.clone()], "@label(\"last\")");
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "root");
    assert_eq!(&first[related.span.clone()], "@label(\"first\")");
    assert!(matches!(
        invalid.kind,
        DiagnosticKind::InvalidTraitValue { .. }
    ));
    assert_eq!(invalid.primary.source, "root");
    assert_eq!(&first[invalid.primary.span.clone()], "@documentation(42)");
}

#[test]
fn validates_length_after_concatenating_applications() {
    let doc = parse_document(SCHEMA).unwrap();
    let model = assemble(&[("schema", &doc)]).unwrap();
    let MetadataValue::Array(records) = &model.traits["example.schema#S"]["example.schema#records"]
    else {
        panic!("expected merged records");
    };
    assert_eq!(records.len(), 2);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test_case(
    r#"@enum([{value:"one",name:"FIRST"},{value:"one",name:"SECOND"}]) string E"#,
    "",
    "definition",
    r#"@enum([{value:"one",name:"FIRST"},{value:"one",name:"SECOND"}])"#,
    r#"$[1].value: duplicate wire value "one""#;
    "duplicate wire in one application"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"one",name:"SECOND"}])"#,
    "apply",
    r#"@enum([{value:"one",name:"SECOND"}])"#,
    r#"$[1].value: duplicate wire value "one""#;
    "duplicate wire in another file"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"two",name:"FIRST"}])"#,
    "apply",
    r#"@enum([{value:"two",name:"FIRST"}])"#,
    r#"$[1].name: duplicate name "FIRST""#;
    "duplicate name in another file"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"two"}])"#,
    "apply",
    r#"@enum([{value:"two"}])"#,
    "$[1].name: missing name in a named enum";
    "unnamed contribution after named declaration"
)]
#[test_case(
    r#"@enum([{value:"one"}]) string E"#,
    r#"apply E @enum([{value:"two",name:"SECOND"}])"#,
    "definition",
    r#"@enum([{value:"one"}])"#,
    "$[0].name: missing name in a named enum";
    "unnamed declaration before named contribution"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"two",name:2}])"#,
    "apply",
    r#"@enum([{value:"two",name:2}])"#,
    "$[1].name: expected string value for smithy.api#EnumConstantBodyName";
    "invalid name type uses prelude diagnostic"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"two",name:"2BAD"}])"#,
    "apply",
    r#"@enum([{value:"two",name:"2BAD"}])"#,
    r#"$[1].name: does not match pattern "^[a-zA-Z_][a-zA-Z_0-9]*$""#;
    "invalid name grammar uses prelude diagnostic"
)]
#[test_case(
    r#"@enum([{value:"one",name:"FIRST"}]) string E"#,
    r#"apply E @enum([{value:"two",name:"SECOND\n"}])"#,
    "apply",
    r#"@enum([{value:"two",name:"SECOND\n"}])"#,
    r#"$[1].name: does not match pattern "^[a-zA-Z_][a-zA-Z_0-9]*$""#;
    "name cannot end in a newline"
)]
fn rejects_legacy_enum_at_contributing_application(
    definition: &str,
    application: &str,
    source: &str,
    annotation: &str,
    reason: &str,
) {
    let definition = format!("{HEADER}{definition}");
    let application = format!("{HEADER}{application}");
    let doc = parse_document(&definition).unwrap();
    let apply = parse_document(&application).unwrap();
    let files = [("definition", &doc), ("apply", &apply)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    let expected = DiagnosticKind::InvalidTraitValue {
        target: "example.schema#E".into(),
        trait_id: "smithy.api#enum".into(),
        reason: reason.into(),
    };
    assert_eq!(finding.kind, expected);
    assert_eq!(finding.primary.source, source);
    let input = if source == "apply" {
        &application
    } else {
        &definition
    };
    assert_eq!(&input[finding.primary.span.clone()], annotation);
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.span, finding.primary.span);
    assert_eq!(first.message, expected.to_string());
}

#[test_case("value", Some("one"), r#""value":"two""#, r#""value":"one""#, r#"$[1].value: duplicate wire value "one""#; "duplicate wire")]
#[test_case("name", Some("FIRST"), r#""name":"SECOND""#, r#""name":"FIRST""#, r#"$[1].name: duplicate name "FIRST""#; "duplicate name")]
#[test_case("name", None, r#""name":"SECOND","#, "", "$[1].name: missing name in a named enum"; "mixed names")]
fn rejects_legacy_enum_across_interchange(
    field: &str,
    replacement: Option<&str>,
    json_field: &str,
    json_replacement: &str,
    reason: &str,
) {
    const TRAIT: &str = "smithy.api#enum";
    let source = format!(
        r#"{HEADER}@enum([{{value:"one",name:"FIRST"}},{{value:"two",name:"SECOND"}}]) string E"#
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    let valid = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&valid).unwrap(), model);
    assert!(to_idl(&model).is_ok());

    let values = model.traits.get_mut("example.schema#E").unwrap();
    let Some(MetadataValue::Array(entries)) = values.get_mut(TRAIT) else {
        panic!("expected legacy enum array");
    };
    let MetadataValue::Object(second) = &mut entries[1] else {
        panic!("expected legacy enum definition");
    };
    drop(second.remove(field).unwrap());
    if let Some(replacement) = replacement {
        drop(second.insert(field.into(), MetadataValue::String(replacement.into())));
    }
    let expected = model.validate_trait_values().unwrap_err().to_string();
    assert!(expected.ends_with(reason), "{expected}");
    assert_eq!(to_idl(&model).unwrap_err(), expected);
    assert_eq!(to_json_ast(&model).unwrap_err(), expected);
    let invalid = valid.replace(json_field, json_replacement);
    assert_ne!(invalid, valid);
    assert_eq!(from_json_ast(&invalid).unwrap_err(), expected);
}

#[test_case(r#"{value:"one"},{value:"two"}"#; "all unnamed")]
#[test_case(r#"{value:"one",name:"first"},{value:"two",name:"FIRST"},{value:"three",name:"_a0"}"#; "case sensitive names and underscore")]
fn accepts_legacy_enum_names(entries: &str) {
    let doc = parse_document(&format!("{HEADER}@enum([{entries}]) string E")).unwrap();
    let model = assemble(&[("enum", &doc)]).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert!(to_idl(&model).is_ok());
}

#[test_case("@mixin structure Fields { @required label: String }\n@trait structure note with [Fields] {}"; "inherited member")]
#[test_case("@trait @mixin structure Fields { @required label: String }\nstructure note with [Fields] {}"; "inherited trait marker")]
#[test_case("@mixin structure Fields { label: String }\n@trait structure note with [Fields] { @required $label }"; "required on elided mixin member")]
#[test_case("resource R { identifiers: { label: String } }\n@trait structure note for R { @required $label }"; "required on elided resource identifier")]
fn checks_expanded_trait_on_service(definition: &str) {
    let source = format!("{HEADER}{definition}\n@note service Api {{ version: \"1\" }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue {target, reason, ..}
        if target == "example.schema#Api" && reason.contains("missing required member label"))
    );
    let valid =
        parse_document(&source.replace("@note service", "@note(label: \"hi\") service")).unwrap();
    let model = assemble(&[("api", &valid)]).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test]
fn reports_inherited_service_application_once_at_its_origin() {
    let base = format!("{HEADER}@trait string note\n@note(1) @mixin service Base {{}}");
    let doc = parse_document(&base).unwrap();
    let api = parse_document(&format!(
        "{HEADER}service Api with [Base] {{version:\"1\"}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("base", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(finding.primary.source, "base");
    assert_eq!(&base[finding.primary.span.clone()], "@note(1)");
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue {target, ..}
        if target == "example.schema#Base")
    );
}

#[test]
fn distinguishes_protocol_markers_on_one_target() {
    let protocol =
        parse_document(include_str!("../fixtures/protocol-index/indexed.smithy")).unwrap();
    let source = format!("{HEADER}@smithy.protocols#indexed @smithy.protocols#idx(1) string S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [indexed, idx] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        &source[indexed.primary.span.clone()],
        "@smithy.protocols#indexed"
    );
    assert_eq!(
        &source[idx.primary.span.clone()],
        "@smithy.protocols#idx(1)"
    );
}

#[test]
fn reports_inherited_indexed_on_non_service_at_its_origin() {
    let protocol =
        parse_document(include_str!("../fixtures/protocol-index/indexed.smithy")).unwrap();
    let source = format!("{HEADER}@smithy.protocols#indexed @mixin structure Base {{}}");
    let base = parse_document(&source).unwrap();
    let api = parse_document(&format!("{HEADER}structure Api with [Base] {{}}")).unwrap();
    let report =
        assemble_with_diagnostics(&[("protocol", &protocol), ("api", &api), ("base", &base)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|finding| (
                finding.kind.clone(),
                finding.primary.source.as_str(),
                &source[finding.primary.span.clone()],
            ))
            .collect::<Vec<_>>(),
        [
            (
                DiagnosticKind::IndexedTarget("example.schema#Api".into()),
                "base",
                "@smithy.protocols#indexed"
            ),
            (
                DiagnosticKind::IndexedTarget("example.schema#Base".into()),
                "base",
                "@smithy.protocols#indexed"
            ),
        ]
    );
}

#[test_case("range", "double", "\"NaN\"", "requires min or max"; "missing bounds")]
#[test_case("range(min: false)", "double", "\"NaN\"", "$.min: expected bigDecimal"; "malformed bound")]
#[test_case("range(min: false, max: 1)", "double", "\"NaN\"", "$.min: expected bigDecimal"; "malformed minimum with usable maximum")]
#[test_case("range(min: 1, max: \"NaN\")", "double", "\"NaN\"", "$.max: expected bigDecimal"; "malformed maximum with usable minimum")]
#[test_case("length(min: false, max: 1)", "string", "\"wide\"", "$.min: expected long"; "malformed minimum suppresses maximum violation")]
#[test_case("length(min: 2, max: 1.5)", "string", "\"x\"", "$.max: expected long"; "fractional maximum suppresses minimum violation")]
#[test_case("length(max:-1)", "string", "\"x\"", "max must be nonnegative"; "negative length")]
#[test_case("length(min:2,max:1)", "string", "\"x\"", "min 2 exceeds max 1"; "reversed length")]
#[test_case("range(min:2,max:1)", "integer", "1", "min 2 exceeds max 1"; "reversed range")]
#[test_case("range(min:128)", "byte", "1", "128 does not fit byte"; "out of type range")]
#[test_case("range(min:2,max:128)", "byte", "1", "128 does not fit byte"; "invalid peer suppresses usable minimum")]
#[test_case("enum([{value:1}])", "string", "\"1\"", "expected string"; "malformed legacy enum wire")]
#[test_case("enum([])", "string", "\"missing\"", "length min 1"; "empty legacy enum")]
#[test_case("enum([{name:\"X\"}])", "string", "\"missing\"", "missing required member value"; "absent legacy enum wire")]
#[test_case("idRef(failWhenMissing:1)", "string", "\"invalid\"", "expected boolean"; "malformed reference constraint")]
fn invalid_constraints_report_only_the_definition(
    annotation: &str,
    kind: &str,
    wire: &str,
    reason: &str,
) {
    let source =
        format!("{HEADER}@t({wire}) string A\n@trait @{annotation} {kind} t\n@t({wire}) string Z");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("bounds", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        &source[finding.primary.span.clone()],
        format!("@{annotation}")
    );
    let constraint = annotation
        .split_once('(')
        .map_or(annotation, |(name, _)| name);
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue { trait_id, reason: actual, .. }
            if trait_id == &format!("smithy.api#{constraint}") && actual.contains(reason)),
        "{finding:?}"
    );
}

#[test_case("intEnum t { X\n}", "1", "2"; "missing integer wire")]
#[test_case("enum t { X = \"\"\n}", "\"a\"", "\"b\""; "empty string wire")]
fn incomplete_enum_reports_only_the_definition(definition: &str, first: &str, last: &str) {
    let source = format!("{HEADER}@t({first}) string A\n@trait {definition}\n@t({last}) string Z");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("enum", &doc)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [finding] if matches!(
            &finding.kind, DiagnosticKind::InvalidEnumValue(id, _) if id == "example.schema#t$X"
        )),
        "{:?}",
        report.diagnostics
    );
}

#[test_case("@uniqueItems(1) list t { member: String }", "[\"a\",\"a\"]", "uniqueItems"; "duplicate list items")]
#[test_case("structure t { @required(1) v: String }", "{}", "required"; "missing member")]
#[test_case("structure t { @required(1) v: Document }", "v:null", "required"; "null document")]
fn invalid_marker_reports_only_the_definition(definition: &str, wire: &str, marker: &str) {
    let source = format!("{HEADER}@t({wire}) string A\n@trait {definition}\n@t({wire}) string Z");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("marker", &doc)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [finding] if matches!(
            &finding.kind, DiagnosticKind::InvalidTraitValue { trait_id, reason, .. }
                if trait_id == &format!("smithy.api#{marker}") && reason.contains("expected structure")
        )),
        "{:?}",
        report.diagnostics
    );
}

#[test_case("@range(min:2) byte t", "1", "range min 2"; "valid bound checks both applications")]
#[test_case("@range(min:128) byte t", "false", "expected byte"; "invalid bound preserves node type checks")]
#[test_case("@enum([]) string t", "false", "expected string"; "invalid enum preserves node type checks")]
#[test_case("@enum([{value:\"v\"}]) string t", "\"x\"", "not a member"; "valid enum checks both applications")]
#[test_case("intEnum t { X\n}", "false", "expected intEnum"; "incomplete integer enum checks type")]
#[test_case("enum t { X = \"\"\n}", "false", "expected enum"; "incomplete string enum checks type")]
#[test_case("intEnum t { X = 1\n}", "2", "expected intEnum"; "complete enum checks membership")]
#[test_case("intEnum t { X = 1\nY = 1\n}", "2", "expected intEnum"; "duplicate wires still check membership")]
#[test_case("@uniqueItems list t { member: String }", "[\"a\",\"a\"]", "duplicate item"; "valid uniqueness marker")]
#[test_case("structure t { @required v: String }", "{}", "missing required"; "valid required marker")]
#[test_case("@sparse(1) list t { member: String }", "[null]", "null in non-sparse"; "invalid sparse marker")]
#[test_case("@uniqueItems(1) list t { member: String }", "[1]", "expected string"; "invalid uniqueness preserves element checks")]
#[test_case("structure t { @required(1) v: String }", "v:1", "expected string"; "invalid required preserves member checks")]
fn independent_application_errors_survive(definition: &str, wire: &str, reason: &str) {
    let source = format!("{HEADER}@t({wire}) string A\n@trait {definition}\n@t({wire}) string Z");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("bounds", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|finding| matches!(&finding.kind,
        DiagnosticKind::InvalidTraitValue { reason: actual, .. } if actual.contains(reason)))
            .count(),
        2,
        "{:?}",
        report.diagnostics
    );
}

#[test]
fn matches_java_severities_for_trait_fields_and_omitted_map() {
    let source = include_str!("../fixtures/traits/errors.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("errors", &doc)]);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| (d.severity(), &source[d.primary.span.clone()]))
        .collect();
    assert_eq!(
        findings,
        [
            (Severity::Error, "@note"),
            (Severity::Error, "@note(choice: {other: true})"),
            (
                Severity::Warning,
                r#"@note(choice: {text: "ok"}, extra: 1)"#
            ),
            (Severity::Error, "@externalDocumentation"),
        ]
    );
}

#[test_case("@externalDocumentation", "length min 1"; "omitted prelude map")]
#[test_case("@externalDocumentation({})", "length min 1"; "explicit empty prelude map")]
#[test_case(r#"@externalDocumentation({"":"https://example.org"})"#, "(key): smithy.api#length"; "private map key")]
#[test_case(r#"@http(method: "", uri: "/")"#, "$.method: smithy.api#length"; "private nonempty string")]
#[test_case(r#"@http(method: "GET", uri: "/", code: 1000)"#, "range max 999"; "prelude member range")]
#[test_case(r#"@error("CLIENT")"#, "enum value"; "prelude enum wire spelling")]
#[test_case(r#"@trait(structurallyExclusive: "both")"#, "enum value"; "private enum")]
#[test_case("@trait string t\n@t", "expected string"; "omitted scalar")]
#[test_case("@trait byte t\n@t(-129)", "expected byte"; "byte underflow")]
#[test_case("@trait long t\n@t(9223372036854775808)", "expected long"; "long overflow")]
#[test_case("@trait integer t\n@t(1.0)", "expected integer"; "decimal integer")]
#[test_case("@trait boolean t\n@t(1)", "expected boolean"; "wrong scalar type")]
#[test_case("@trait list t { member: String }\n@t({})", "expected list"; "wrong collection type")]
#[test_case("@trait list t { member: Document }\n@t([null])", "non-sparse list"; "dense list")]
#[test_case("@trait map t { key: String value: String }\n@t(a: null)", "non-sparse map"; "dense map")]
#[test_case("@trait structure t { @required v: Document }\n@t(v: null)", "$.v: unexpected null"; "required null")]
#[test_case("@trait structure t { v: U }\nunion U { a: String }\n@t(v: {})", "exactly one"; "empty union")]
#[test_case("@trait structure t { v: U }\nunion U { a: String b: Byte }\n@t(v: {a:\"x\" b:1})", "exactly one"; "two alternatives")]
#[test_case("@trait structure t { v: U }\nunion U { a: String }\n@t(v: {b:1})", "unknown union member"; "unknown alternative")]
#[test_case("@trait structure t { v: E }\nintEnum E { A = 1\n}\n@t(v: 2)", "intEnum value"; "integer enum")]
#[test_case("@trait list t { member: E }\nenum E { A = \"x\"\n}\n@t([\"A\"])", "enum value"; "string enum wire value")]
#[test_case("@trait @enum([{value: \"ok\"}]) string t\n@t(\"bad\")", "smithy.api#enum"; "deprecated enum wire value")]
#[test_case("@trait @range(max: 1.000000000000000001) bigDecimal t\n@t(1.000000000000000002)", "range max"; "decimal precision")]
#[test_case("@trait @range(min: -1e100000000000000000000) bigDecimal t\n@t(-1e100000000000000000001)", "range min"; "huge negative magnitude")]
#[test_case("@trait structure t { v: Num }\n@range(max:2) integer Num\n@t(v:3)", "range max"; "target range fallback")]
#[test_case("@trait structure t { @range(min:0) v: Num }\n@range(min:-2) integer Num\n@t(v:-1)", "range min 0"; "member range rejects")]
#[test_case("@trait @range(max:\"9223372036854775808\") bigInteger t\n@t(\"9223372036854775809\")", "range max 9223372036854775808"; "quoted integer exact bound")]
#[test_case("@trait @range(max:1.234567890123456789) bigDecimal t\n@t(\"1.234567890123456790\")", "range max"; "quoted decimal exact bound")]
#[test_case("@trait bigInteger t\n@t(\"1.0\")", "expected bigInteger"; "quoted integer rejects decimal")]
#[test_case("@trait bigDecimal t\n@t(\"1e+\")", "expected bigDecimal"; "quoted decimal rejects incomplete exponent")]
#[test_case("@trait blob t\n@t(\"not base64!\")", "invalid Base64"; "blob alphabet")]
#[test_case("@trait blob t\n@t(\"AA=\")", "invalid Base64"; "blob partial padding")]
#[test_case("@trait @length(max:1) blob t\n@t(\"AAA=\")", "length max 1, found 2"; "blob byte count")]
#[test_case("@trait @range(max:1) float t\n@t(\"Infinity\")", "range max 1"; "positive infinity exceeds maximum")]
#[test_case("@trait @range(min:0) double t\n@t(\"-Infinity\")", "range min 0"; "negative infinity below minimum")]
#[test_case("@trait @range(min:0 max:1) double t\n@t(\"NaN\")", "range requires an ordered number"; "NaN cannot satisfy bounds")]
#[test_case("@trait @pattern(\"^ok$\") string t\n@t(\"no\")", "does not match pattern"; "pattern mismatch")]
#[test_case("@trait @pattern(\"^.$\") string t\n@t(\"🌷\")", "does not match pattern"; "flagless pattern uses UTF-16 code units")]
#[test_case("@trait structure t { @length(max:2) v: Text }\n@pattern(\"^ok$\") string Text\n@t(v:\"no\")", "does not match pattern"; "unrelated member constraint preserves target pattern")]
#[test_case("@trait @idRef string t\n@t(\"Relative\")", "expected absolute shape ID"; "quoted relative idRef")]
#[test_case("@trait @idRef string t\n@t(\"bad..ns#Root\")", "expected absolute shape ID"; "malformed idRef namespace")]
#[test_case("@trait @idRef string t\n@t(\"example.schema#Root$\")", "expected absolute shape ID"; "empty idRef member")]
#[test_case("@trait @idRef string t\n@t(\"example.schema#Root$a$b\")", "expected absolute shape ID"; "multiple idRef members")]
#[test_case("@trait @idRef(failWhenMissing: true) string t\n@t(\"example.schema#Missing\")", "does not exist"; "missing idRef root")]
#[test_case("@trait @idRef(selector:\"integer\") string t\n@t(String)", "does not match selector"; "idRef checks present target even when missing allowed")]
#[test_case("@trait @idRef(selector:\"set\") string t\nlist L { member: String }\n@t(L)", "does not match selector"; "set is not a list")]
#[test_case("@trait @idRef(selector:\"set\") string t\n@uniqueItems list L { member: String }\n@t(L)", "does not match selector"; "unique list is not a set")]
#[test_case("@trait @idRef(selector:\"integer\", failWhenMissing:true) string t\n@t(String)", "does not match selector"; "idRef checks present required target")]
#[test_case("@trait @idRef(selector:\"integer\", errorMessage:\"bad reference\") string t\n@t(String)", "$: bad reference"; "idRef selector custom message")]
#[test_case("@trait structure t { @idRef(selector:\"integer\") v: String }\n@t(v:String)", "$.v: shape ID smithy.api#String does not match selector"; "member idRef selector")]
#[test_case("structure Root { a: String }\n@trait @idRef(failWhenMissing: true) string t\n@t(\"example.schema#Root$b\")", "does not exist"; "missing idRef member")]
#[test_case("@idRef(failWhenMissing: true, errorMessage: \"missing reference\") string Ref\n@trait structure t { v: Ref }\n@t(v:\"example.schema#Missing\")", "$.v: missing reference"; "target idRef fallback and message")]
#[test_case("@trait @uniqueItems list t { member: BigDecimal }\n@t([1.0, \"1e0\"])", "$[1]: duplicate item"; "numeric value equality")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([-0.5, \"1969-12-31T23:59:59.500Z\"])", "$[1]: duplicate item"; "timestamp value equality")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([-0.8765432109, \"1969-12-31T23:59:59.1234567891Z\"])", "$[1]: duplicate item"; "exact negative epoch equality")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([0.1234567891, \"1970-01-01T00:00:00.123456789100Z\"])", "$[1]: duplicate item"; "exact positive epoch equality")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([\"2016-12-31T23:59:60Z\", \"2016-12-31t23:59:60.000Z\"])", "$[1]: duplicate item"; "same leap second")]
#[test_case("@trait @uniqueItems list t { member: Blob }\n@t([\"AA==\", \"AB\"])", "$[1]: duplicate item"; "blob value equality")]
#[test_case("@trait @uniqueItems list t { member: Row }\nstructure Row { n: BigDecimal s: String }\n@t([{n: 1.0, s:\"x\"}, {s:\"x\", n:1e0}])", "$[1]: duplicate item"; "aggregate value equality")]
fn rejects_invalid_values(body: &str, reason: &str) {
    let source = format!("{HEADER}{body} string S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitValue {target, reason: detail, ..}
        if target == "example.schema#S" && detail.contains(reason)),
        "{error:?}"
    );
}

#[test_case("@trait @sparse list t { member: String }\n@t([null])"; "sparse list")]
#[test_case("@trait @sparse map t { key: String value: Boolean }\n@t(a:null)"; "sparse map")]
#[test_case("@trait @length(max:1) string t\n@t(\"🌷\")"; "unicode scalar length")]
#[test_case("@trait @range(min:-2.5 max:-2.5) bigDecimal t\n@t(-25e-1)"; "inclusive decimal bounds")]
#[test_case("@trait structure t { @range(min:0) v: Num }\n@range(max:2) integer Num\n@t(v:3)"; "member range replaces whole target range")]
#[test_case("@trait structure t { @range(min:0) v: Num }\n@range(min:1) integer Num\n@t(v:0)"; "member range replaces matching target bound")]
#[test_case("@trait @range(min:\"9223372036854775808\") bigInteger t\n@t(\"9223372036854775808\")"; "quoted integer")]
#[test_case("@trait @range(max:\"1.234567890123456789\") bigDecimal t\n@t(\"1.2345678901234567890\")"; "quoted decimal")]
#[test_case("@trait @enum([{value:\"yes\", name:\"YES\"}]) string t\n@t(\"yes\")"; "legacy enum wire value")]
#[test_case("@range(min: 2) intEnum E { ONE = 1\n}\n@trait structure t { @range(min: 1) v: E }\n@t(v: 1)"; "member range replaces intEnum target range")]
#[test_case("@trait @length(min:1 max:1) blob t\n@t(\"AA==\")"; "one decoded blob byte")]
#[test_case("@trait @length(max:1) blob t\n@t(\"AA\")"; "unpadded blob")]
#[test_case("@trait @range(min:0) float t\n@t(\"Infinity\")"; "positive infinity satisfies minimum")]
#[test_case("@trait @range(max:0) double t\n@t(\"-Infinity\")"; "negative infinity satisfies maximum")]
#[test_case("@trait double t\n@t(\"NaN\")"; "unconstrained NaN")]
#[test_case("@trait @pattern(\"ok\") string t\n@t(\"!ok!\")"; "pattern substring")]
#[test_case(r#"@trait @pattern("^(a)\\1$") string t
@t("aa")"#; "ECMAScript backreference")]
#[test_case(r#"@trait @pattern("^foo\\-bar$") string t
@t("foo-bar")"#; "flagless identity escape")]
#[test_case("@trait @pattern(\"^..$\") string t\n@t(\"🌷\")"; "flagless supplementary character is two code units")]
#[test_case("@trait structure t { @pattern(\"^no$\") v: Text }\n@pattern(\"^ok$\") string Text\n@t(v:\"no\")"; "member pattern replaces target pattern")]
#[test_case("@trait @idRef(failWhenMissing: true) string t\n@t(\"smithy.api#http$method\")"; "existing prelude idRef member")]
#[test_case("@trait @idRef(failWhenMissing: true) string t\n@t(\"smithy.api#NonEmptyString\")"; "idRef existence includes private prelude shapes")]
#[test_case("@mixin structure Base { a: String }\nstructure Root with [Base] {}\n@trait @idRef(failWhenMissing: true) string t\n@t(Root$a)"; "existing inherited idRef member")]
#[test_case("@mixin structure Base {}\nstructure Root with [Base] {}\n@trait @idRef(selector:\"structure <-[mixin]- structure\") string t\n@t(Root)"; "idRef mixin consumer")]
#[test_case("@trait @idRef(selector:\"integer\") string t\n@t(\"example.schema#Missing\")"; "idRef ignores absent optional target")]
#[test_case("@trait @idRef(selector:\"structure > member\") string t\nstructure Root { x: String }\n@t(\"example.schema#Root$x\")"; "idRef uses traversal outputs")]
#[test_case("@idRef(selector:\"integer\") string Ref\n@trait structure t { @idRef(selector:\"string\") v: Ref }\n@t(v:String)"; "member idRef replaces target selector")]
#[test_case("@idRef(failWhenMissing: true) string Ref\n@trait structure t { @idRef v: Ref }\n@t(v:\"example.schema#Missing\")"; "member idRef replaces target policy")]
#[test_case("@trait @idRef(failWhenMissing: false) string t\n@t(\"example.schema#Missing$a\")"; "idRef can allow missing member")]
#[test_case("@trait @uniqueItems list t { member: BigDecimal }\n@t([\"1.000000000000000001\", \"1.000000000000000002\"])"; "unique exact decimals")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([\"2016-12-31T23:59:59Z\", \"2016-12-31T23:59:60Z\", 1483228800, \"2017-01-01T00:00:00.1Z\", \"2016-12-31T23:59:60.1Z\"])"; "leap second distinct from adjacent epoch seconds")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }\n@t([\"1970-01-01T00:00:00.1234567891Z\", \"1970-01-01T00:00:00.1234567892Z\"])"; "timestamp fractions past nanoseconds remain distinct")]
#[test_case("@trait structure t { child: Child }\nstructure Child { child: Child }\n@t(child:{child:{}})"; "finite recursive value")]
#[test_case("@trait integer t\n@t(-0)"; "negative zero integer")]
#[test_case("@trait bigDecimal t\n@t(-1.25E+0002)"; "padded exponent with plus sign")]
fn accepts_valid_values(body: &str) {
    let doc = parse_document(&format!("{HEADER}{body} string S")).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert!(model.traits.contains_key("example.schema#S"));
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert!(to_idl(&model).is_ok());
}

#[test_case("@enum([{value:\"target\"}]) string Text\n@trait structure t { @enum([{value:\"member\"}]) v: Text }\n@t(v:\"member\")", false; "member legacy enum replaces target enum")]
#[test_case("@enum([{value:\"target\"}]) string Text\n@trait structure t { @enum([{value:\"member\"}]) v: Text }\n@t(v:\"target\")", true; "member legacy enum rejects target wire value")]
fn member_enum_selector(body: &str, rejected_value: bool) {
    let doc = parse_document(&format!("{HEADER}{body} string S")).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let (selector, errors) = report.diagnostics.split_last().unwrap();
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
        if target == "example.schema#t$v" && trait_id == "smithy.api#enum")
    );
    if rejected_value {
        assert!(
            matches!(errors, [error] if matches!(&error.kind, DiagnosticKind::InvalidTraitValue { reason, .. }
            if reason.contains("$.v: \"target\" is not a member")))
        );
    } else {
        assert_eq!(errors, []);
    }
}

#[test_case("@trait @legacy([{value:\"legacy\", name:\"LEGACY\"}]) enum t { CURRENT = \"current\"\n}", "\"current\"", "\"legacy\"", MetadataValue::String("legacy".into()), "expected enum value"; "deprecated enum does not replace native enum")]
#[test_case("@enum([{value:\"root\"}]) string Text\n@trait structure t { a: Text\n @legacy([{value:\"member\"}]) b: Text\n c: Text }", r#"{"a":"root","b":"member","c":"root"}"#, r#"{"a":"root","b":"root","c":"root"}"#, MetadataValue::Object(BTreeMap::from([("a".into(), MetadataValue::String("root".into())), ("b".into(), MetadataValue::String("root".into())), ("c".into(), MetadataValue::String("root".into()))])), "$.b: \"root\" is not a member"; "legacy enum indexes effective member definitions separately")]
fn legacy_enum_precedence(
    schema: &str,
    valid: &str,
    invalid: &str,
    invalid_node: MetadataValue,
    reason: &str,
) {
    // Capture both errors in IDL; interchange reports the value failure first.
    let body = schema.replace("@legacy", "@enum");
    let doc = parse_document(&format!("{HEADER}{body}\n@t({invalid}) string S")).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let [value, selector] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&value.kind, DiagnosticKind::InvalidTraitValue { reason: detail, .. } if detail.contains(reason))
    );
    let DiagnosticKind::InvalidTraitTarget {
        target, trait_id, ..
    } = &selector.kind
    else {
        panic!("{selector:?}")
    };
    assert_eq!(trait_id, "smithy.api#enum");

    // A document trait lets us construct the otherwise selector-invalid model.
    let schema = schema.replace("@enum", "@legacy");
    let doc = parse_document(&format!(
        "{HEADER}@trait document legacy\n{schema}\n@t({valid}) string S"
    ))
    .unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("\"example.schema#legacy\":[", "\"smithy.api#enum\":[");
    assert_eq!(from_json_ast(&json).unwrap_err(), selector.kind.to_string());
    let invalid_json = json.replace(
        &format!("\"example.schema#t\":{valid}"),
        &format!("\"example.schema#t\":{invalid}"),
    );
    assert!(from_json_ast(&invalid_json).unwrap_err().contains(reason));
    let mut restore_enum = |id: &str| {
        let traits = model.traits.get_mut(id).unwrap();
        let legacy = traits.remove("example.schema#legacy").unwrap();
        drop(traits.insert("smithy.api#enum".into(), legacy));
    };
    if model.shapes.contains_key("example.schema#Text") {
        restore_enum("example.schema#Text");
    }
    restore_enum(target);
    model.validate_trait_values().unwrap();
    assert_eq!(to_json_ast(&model).unwrap_err(), selector.kind.to_string());
    let traits = model.traits.get_mut("example.schema#S").unwrap();
    drop(traits.insert("example.schema#t".into(), invalid_node));
    assert!(to_json_ast(&model).unwrap_err().contains(reason));
    assert!(to_idl(&model).unwrap_err().contains(reason));
}

#[test_case("length", "string", "min", 0; "length without either bound")]
#[test_case("range", "integer", "max", 1; "range without either bound")]
fn requires_bound_without_trait_application(id: &str, kind: &str, bound: &str, limit: u8) {
    let source = format!("{HEADER}@{id} {kind} S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&source[finding.primary.span.clone()], format!("@{id}"));
    let reason = format!("smithy.api#{id} requires min or max");
    assert!(finding.kind.to_string().contains(&reason));

    let source = source.replace(&format!("@{id}"), &format!("@{id}({bound}: {limit})"));
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace(&format!("{{\"{bound}\":{limit}}}"), "{}");
    assert!(from_json_ast(&json).unwrap_err().contains(&reason));
    drop(model.traits.get_mut("example.schema#S").unwrap().insert(
        format!("smithy.api#{id}"),
        MetadataValue::Object(BTreeMap::new()),
    ));
    assert!(to_json_ast(&model).unwrap_err().contains(&reason));
    assert!(to_idl(&model).unwrap_err().contains(&reason));
}

#[test_case("BOUND string S", "S", "length", "min", "0", "-1", "min must be nonnegative"; "negative length")]
#[test_case("BOUND string S", "S", "length", "max", "0", "-1", "max must be nonnegative"; "negative maximum length")]
#[test_case("BOUND string S", "S", "length", "min: 2, max", "2", "1", "min 2 exceeds max 1"; "reversed length")]
#[test_case("BOUND integer S", "S", "range", "min: 2, max", "2", "1", "min 2 exceeds max 1"; "reversed range")]
#[test_case("BOUND integer S", "S", "range", "min", "0", "0.5", "does not fit integer"; "fractional integer bound")]
#[test_case("BOUND byte S", "S", "range", "max", "127", "256", "does not fit byte"; "byte overflow")]
#[test_case("BOUND long S", "S", "range", "min", "-9223372036854775808", "-9223372036854775809", "does not fit long"; "long underflow")]
#[test_case("BOUND float S", "S", "range", "max", "340282346638528859811704183484516925440", "340282346638528859811704183484516925441", "does not fit float"; "float bound compared before rounding")]
#[test_case("BOUND double S", "S", "range", "min", "-1e308", "-1e309", "does not fit double"; "double underflow")]
#[test_case("structure S { BOUND v: Byte }", "S$v", "range", "max", "127", "128", "does not fit byte"; "prelude member target")]
#[test_case("short Small\n@mixin structure Source { v: Small }\nstructure S with [Source] {}\napply S$v BOUND", "S$v", "range", "min", "-32768", "-32769", "does not fit short"; "resolved inherited member target")]
#[test_case("BOUND intEnum S { ONE = 1\n}", "S", "range", "max", "2147483647", "2147483648", "does not fit intEnum"; "intEnum bound overflow")]
fn validates_bound_definition(
    body: &str,
    target: &str,
    id: &str,
    fields: &str,
    valid: &str,
    invalid: &str,
    reason: &str,
) {
    let invalid_annotation = format!("@{id}({fields}: {invalid})");
    let source = format!("{HEADER}{}", body.replace("BOUND", &invalid_annotation));
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&source[finding.primary.span.clone()], invalid_annotation);
    let target = format!("example.schema#{target}");
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue {target: id, reason: detail, ..}
        if id == &target && detail.contains(reason)),
        "{finding:?}"
    );

    let annotation = format!("@{id}({fields}: {valid})");
    let doc = parse_document(&source.replace(&invalid_annotation, &annotation)).unwrap();
    let mut model = assemble(&[("valid", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(to_idl(&model).is_ok());
    let field = fields.rsplit_once(", ").map_or(fields, |(_, field)| field);
    let invalid_json = json.replace(
        &format!("\"{field}\":{valid}"),
        &format!("\"{field}\":{invalid}"),
    );
    assert!(from_json_ast(&invalid_json).unwrap_err().contains(reason));
    let MetadataValue::Object(bounds) = model
        .traits
        .get_mut(&target)
        .unwrap()
        .get_mut(&format!("smithy.api#{id}"))
        .unwrap()
    else {
        panic!("expected bounds");
    };
    *bounds.get_mut(field).unwrap() = MetadataValue::Number(invalid.into());
    assert!(to_json_ast(&model).unwrap_err().contains(reason));
    assert!(to_idl(&model).unwrap_err().contains(reason));
}

#[test_case("@trait @enum([{value:\"yes\", name:\"YES\"}]) string t", "\"yes\"", "\"YES\"", MetadataValue::String("YES".into()), "is not a member"; "legacy enum uses wire values")]
#[test_case("@range(min:2) intEnum E { ONE = 1\nTWO = 2\n}\n@trait structure t { v: E }", r#"{"v":2}"#, r#"{"v":1}"#, MetadataValue::Object(BTreeMap::from([("v".into(), MetadataValue::Number("1".into()))])), "$.v: smithy.api#range min 2"; "intEnum membership must also satisfy range")]
#[test_case("@trait @pattern(\"^ok$\") enum t { YES = \"ok\"\nNO = \"no\"\n}", "\"ok\"", "\"no\"", MetadataValue::String("no".into()), "does not match pattern"; "root string enum pattern")]
#[test_case("@trait @length(min:2) enum t { LONG = \"ok\"\nSHORT = \"a\"\n}", "\"ok\"", "\"a\"", MetadataValue::String("a".into()), "$: smithy.api#length min 2"; "root string enum length")]
#[test_case("@length(min:3) enum E { LONG = \"ok\"\nSHORT = \"a\"\n}\n@trait structure t { @length(min:2) v: E }", r#"{"v":"ok"}"#, r#"{"v":"a"}"#, MetadataValue::Object(BTreeMap::from([("v".into(), MetadataValue::String("a".into()))])), "$.v: smithy.api#length min 2"; "member length replaces string enum length")]
#[test_case("@trait @idRef(failWhenMissing: true) enum t { FOUND = \"example.schema#S\"\nRELATIVE = \"Relative\"\n}", "\"example.schema#S\"", "\"Relative\"", MetadataValue::String("Relative".into()), "expected absolute shape ID"; "string enum idRef syntax")]
#[test_case("@trait @idRef(failWhenMissing: true) enum t { FOUND = \"example.schema#S\"\nMISSING = \"example.schema#Missing\"\n}", "\"example.schema#S\"", "\"example.schema#Missing\"", MetadataValue::String("example.schema#Missing".into()), "does not exist"; "string enum idRef existence")]
#[test_case("@trait timestamp t", "\"0001-01-01T00:00:00Z\"", "\"0000-12-31T23:59:59Z\"", MetadataValue::String("0000-12-31T23:59:59Z".into()), "expected timestamp"; "timestamp calendar minimum")]
#[test_case("@trait timestamp t", "\"9999-12-31T23:59:59.999z\"", "\"9999-12-31T23:59:59+00:00\"", MetadataValue::String("9999-12-31T23:59:59+00:00".into()), "expected timestamp"; "timestamp lowercase UTC without offset")]
#[test_case("@trait timestamp t", "-62135596800", "-62135596800.0000000001", MetadataValue::Number("-62135596800.0000000001".into()), "expected timestamp"; "timestamp epoch minimum is inclusive")]
#[test_case("@trait timestamp t", "253402300799.999", "253402300799.9990000000001", MetadataValue::Number("253402300799.9990000000001".into()), "expected timestamp"; "timestamp epoch maximum is inclusive and exact")]
#[test_case("@trait timestamp t", "2.534023007999990e11", "2.534023008e11", MetadataValue::Number("2.534023008e11".into()), "expected timestamp"; "timestamp epoch maximum accepts exponent and trailing zero")]
#[test_case("@trait timestamp t", "\"9999-12-31T23:59:59.9990000000000z\"", "\"9999-12-31T23:59:59.9990000000001Z\"", MetadataValue::String("9999-12-31T23:59:59.9990000000001Z".into()), "expected timestamp"; "timestamp calendar maximum is inclusive and exact")]
#[test_case("@trait timestamp t", "\"9999-12-31T23:59:59.9989999999999Z\"", "\"+10000-01-01T00:00:00Z\"", MetadataValue::String("+10000-01-01T00:00:00Z".into()), "expected timestamp"; "timestamp calendar preserves precision below maximum")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }", r#"[-0.5,"1969-12-31T23:59:59.501z"]"#, r#"[-0.5,"1969-12-31t23:59:59.500z"]"#, MetadataValue::Array(vec![MetadataValue::Number("-0.5".into()), MetadataValue::String("1969-12-31t23:59:59.500z".into())]), "$[1]: duplicate item"; "lowercase timestamp equals exact epoch")]
#[test_case("@trait @uniqueItems list t { member: Timestamp }", r#"["2016-12-31T23:59:60.1000000001Z","2016-12-31T23:59:60.1z"]"#, r#"["2016-12-31T23:59:60.1Z","2016-12-31T23:59:60.100z"]"#, MetadataValue::Array(vec![MetadataValue::String("2016-12-31T23:59:60.1Z".into()), MetadataValue::String("2016-12-31T23:59:60.100z".into())]), "$[1]: duplicate item"; "lowercase leap second keeps exact equality")]
#[test_case("@trait timestamp t", "\"2016-12-31T23:59:60Z\"", "\"2016-12-31T12:34:60Z\"", MetadataValue::String("2016-12-31T12:34:60Z".into()), "expected timestamp"; "leap second outside last UTC minute")]
#[test_case("@trait timestamp t", "\"2016-12-31T23:59:60Z\"", "\"2020-01-01T23:59:60Z\"", MetadataValue::String("2020-01-01T23:59:60Z".into()), "expected timestamp"; "leap second on wrong UTC date")]
#[test_case("@trait timestamp t", "\"2016-12-31T23:59:60Z\"", "\"2020-12-31T23:59:60Z\"", MetadataValue::String("2020-12-31T23:59:60Z".into()), "expected timestamp"; "leap second on unrecorded UTC date")]
#[test_case("@mixin enum Base { INFERRED\n INHERITED = \"wire\"\n}\nenum E with [Base] { APPLIED }\napply E$APPLIED @enumValue(\"explicit\")\n@trait list t { member: E }", r#"["INFERRED","wire","explicit","wire"]"#, r#"["INFERRED","wire","explicit","INHERITED"]"#, MetadataValue::Array(["INFERRED","wire","explicit","INHERITED"].map(|s| MetadataValue::String(s.into())).into()), "$[3]: expected enum value"; "indexed effective string enum values")]
#[test_case("intEnum E { ZERO = -0\n HI = 2147483647\n LO = -2147483648\n}\n@trait list t { member: E }", "[0,2147483647,-2147483648,0]", "[0,2147483647,-2147483648,0.0]", MetadataValue::Array(["0","2147483647","-2147483648","0.0"].map(|s| MetadataValue::Number(s.into())).into()), "$[3]: expected intEnum value"; "indexed intEnum values preserve integer node kind")]
#[test_case("@trait union t { v: String }", r#"{"v":"ok"}"#, r#"{"v":null}"#, MetadataValue::Object(BTreeMap::from([("v".into(), MetadataValue::Null)])), "$.v: expected string"; "union string rejects null")]
#[test_case("@mixin union Base { @range(max:5) selected: Num }\n@range(max:2) integer Num\n@trait union t with [Base] { other: Num }", r#"{"selected":5}"#, r#"{"selected":6}"#, MetadataValue::Object(BTreeMap::from([("selected".into(), MetadataValue::Number("6".into()))])), "$.selected: smithy.api#range max 5"; "inherited union member range replaces target range")]
#[test_case("union U { text: String\n decimal: BigDecimal }\n@trait @uniqueItems list t { member: U }", r#"[{"decimal":1},{"text":"1e0"}]"#, r#"[{"decimal":1},{"decimal":"1e0"}]"#, MetadataValue::Array([MetadataValue::Number("1".into()), MetadataValue::String("1e0".into())].map(|node| MetadataValue::Object(BTreeMap::from([("decimal".into(), node)]))).into()), "$[1]: duplicate item"; "union unique items normalize selected target")]
#[test_case("@range(min:-1e+0001,max:1e-0001) bigDecimal D\n@trait list t { member: D }", "[-10,0.1,0,-10,0.1]", "[-10,0.1,0,-10,0.100000000000000001]", MetadataValue::Array(["-10","0.1","0","-10","0.100000000000000001"].map(|s| MetadataValue::Number(s.into())).into()), "$[4]: smithy.api#range max 1e-0001"; "cached decimal bounds with signed padded exponents")]
#[test_case("@range(min:-0e-0000,max:0e+0000) bigDecimal D\n@trait list t { member: D }", "[0,0.0,-0.0]", "[0,0.0,-0.0001]", MetadataValue::Array(["0","0.0","-0.0001"].map(|s| MetadataValue::Number(s.into())).into()), "$[2]: smithy.api#range min -0e-0000"; "cached bounds with signed zero exponents")]
#[test_case("@trait structure t { @required v: Document }", r#"{"v":true}"#, r#"{"v":null}"#, MetadataValue::Object(BTreeMap::from([("v".into(), MetadataValue::Null)])), "$.v: unexpected null"; "required structure document rejects null")]
#[test_case("@mixin structure Base { last: String }\nstructure Root with [Base] {}\nstructure Other { Last: String }\n@trait list t { @idRef(failWhenMissing:true,errorMessage:\"missing member\") member: String }", r#"["example.schema#Root$last","example.schema#Other$Last","example.schema#Root$last"]"#, r#"["example.schema#Root$last","example.schema#Other$Last","example.schema#Root$Last"]"#, MetadataValue::Array(["example.schema#Root$last","example.schema#Other$Last","example.schema#Root$Last"].map(|s| MetadataValue::String(s.into())).into()), "$[2]: missing member"; "idRef member index is root local and case sensitive")]
fn rejects_invalid_values_across_interchange(
    schema: &str,
    valid: &str,
    invalid: &str,
    invalid_node: MetadataValue,
    reason: &str,
) {
    rejects_invalid_values(&format!("{schema}\n@t({invalid})"), reason);
    let doc = parse_document(&format!("{HEADER}{schema}\n@t({valid}) string S")).unwrap();
    let mut model = assemble(&[("valid", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(to_idl(&model).is_ok());
    let invalid_json = json.replace(
        &format!("\"example.schema#t\":{valid}"),
        &format!("\"example.schema#t\":{invalid}"),
    );
    assert_ne!(invalid_json, json);
    assert!(from_json_ast(&invalid_json).unwrap_err().contains(reason));
    let traits = model.traits.get_mut("example.schema#S").unwrap();
    drop(traits.insert("example.schema#t".into(), invalid_node));
    assert!(to_json_ast(&model).unwrap_err().contains(reason));
    assert!(to_idl(&model).unwrap_err().contains(reason));
}

#[test_case("@trait integer t", "1", "+1", MetadataValue::Number("+1".into()), "$"; "integer leading plus")]
#[test_case("@trait integer t", "1", "01", MetadataValue::Number("01".into()), "$"; "integer leading zero")]
#[test_case("@trait bigInteger t", "12345678901234567890", "xyz", MetadataValue::Number("xyz".into()), "$"; "bigInteger nonnumeric text")]
#[test_case("@trait bigDecimal t", "-1.25E+0002", "1e+", MetadataValue::Number("1e+".into()), "$"; "bigDecimal incomplete exponent")]
#[test_case("@trait double t", r#""NaN""#, "NaN", MetadataValue::Number("NaN".into()), "$"; "double special requires string node")]
#[test_case("@trait float t", "0.5", ".5", MetadataValue::Number(".5".into()), "$"; "float missing integer part")]
#[test_case(
    "intEnum E { A = 12345\n}\nlist Values { member: E }\n@trait structure t { v: Values }",
    "{v:[12345]}", "+12345",
    MetadataValue::Object(BTreeMap::from([(
        "v".into(), MetadataValue::Array(vec![MetadataValue::Number("+12345".into())])
    )])),
    "$.v[0]"; "intEnum matching wire in nested list"
)]
#[test_case(
    "union U { amount: BigDecimal }\n@trait map t { key: String, value: U }",
    "{entry:{amount:1.0}}", "1.",
    MetadataValue::Object(BTreeMap::from([(
        "entry".into(), MetadataValue::Object(BTreeMap::from([(
            "amount".into(), MetadataValue::Number("1.".into())
        )]))
    )])),
    "$[\"entry\"].amount"; "decimal in map union value"
)]
#[test_case(
    "@trait document t", r#"[{"some.key":1}]"#, "+1",
    MetadataValue::Array(vec![MetadataValue::Object(BTreeMap::from([(
        "some.key".into(), MetadataValue::Number("+1".into())
    )]))]),
    "$[0][\"some.key\"]"; "nested number in open Document"
)]
#[test_case(
    "@trait structure t { doc: Document }", "{doc:{item:1}}", "01",
    MetadataValue::Object(BTreeMap::from([(
        "doc".into(), MetadataValue::Object(BTreeMap::from([(
            "item".into(), MetadataValue::Number("01".into())
        )]))
    )])),
    "$.doc.item"; "nested number in Document member"
)]
#[test_case(
    "@trait structure t {}", "{}", "1e+",
    MetadataValue::Object(BTreeMap::from([(
        "unknown".into(), MetadataValue::Array(vec![MetadataValue::Number("1e+".into())])
    )])),
    "$.unknown[0]"; "nested number in unknown field"
)]
fn rejects_malformed_constructed_trait_numbers(
    schema: &str,
    valid: &str,
    token: &str,
    invalid_node: MetadataValue,
    path: &str,
) {
    let doc = parse_document(&format!("{HEADER}{schema}\n@t({valid}) string S")).unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    model.validate_trait_values().unwrap();
    let traits = model.traits.get_mut("example.schema#S").unwrap();
    *traits.get_mut("example.schema#t").unwrap() = invalid_node;
    assert_eq!(
        model.validate_trait_values(),
        Err(DiagnosticKind::InvalidTraitValue {
            target: "example.schema#S".into(),
            trait_id: "example.schema#t".into(),
            reason: format!("{path}: invalid number {token:?}"),
        })
    );
    let wire_error = format!("invalid node number: {token}");
    assert_eq!(to_idl(&model).unwrap_err(), wire_error);
    assert_eq!(to_json_ast(&model).unwrap_err(), wire_error);
}

#[test]
fn rejects_malformed_unknown_field_with_duplicate_schema_members() {
    let source =
        format!("{HEADER}@trait structure t {{ x: String }}\n@t(x: \"ok\", extra: [1]) string S");
    let doc = parse_document(&source).unwrap();
    let mut model = assemble_with_diagnostics(&[("input", &doc)]).model.unwrap();
    let ResolvedShape::Structure(members) = model.shapes.get_mut("example.schema#t").unwrap()
    else {
        panic!("expected structure trait");
    };
    members.push(members[0].clone());
    model.validate_trait_values().unwrap();

    let value = model
        .traits
        .get_mut("example.schema#S")
        .unwrap()
        .get_mut("example.schema#t")
        .unwrap();
    let MetadataValue::Object(fields) = value else {
        panic!("expected structure value");
    };
    *fields.get_mut("extra").unwrap() =
        MetadataValue::Array(vec![MetadataValue::Number("1e+".into())]);
    assert_eq!(
        model.validate_trait_values(),
        Err(DiagnosticKind::InvalidTraitValue {
            target: "example.schema#S".into(),
            trait_id: "example.schema#t".into(),
            reason: r#"$.extra[0]: invalid number "1e+""#.into(),
        })
    );
}

#[test_case("", MAX_NODE_DEPTH, MetadataValue::Null, true; "64 arrays with a scalar leaf")]
#[test_case("", MAX_NODE_DEPTH, MetadataValue::Object(BTreeMap::new()), false; "65 containers with an empty object leaf")]
#[test_case("doc", MAX_NODE_DEPTH - 1, MetadataValue::Null, true; "64 containers across a typed parent")]
#[test_case("doc", MAX_NODE_DEPTH, MetadataValue::Null, false; "65 containers across a typed parent")]
#[test_case("unknown", MAX_NODE_DEPTH - 1, MetadataValue::Null, true; "64 containers through unknown field")]
#[test_case("unknown", MAX_NODE_DEPTH, MetadataValue::Null, false; "65 containers through unknown field")]
fn constructed_open_nodes_share_wire_depth_limit(
    field: &str,
    arrays: usize,
    leaf: MetadataValue,
    accepted: bool,
) {
    let schema = match field {
        "" => "document t",
        "doc" => "structure t { doc: Document }",
        _ => "structure t {}",
    };
    let doc = parse_document(&format!("{HEADER}@trait {schema}\n@t({{}}) string S")).unwrap();
    let mut model = assemble(&[("depth", &doc)]).unwrap();
    let value = (0..arrays).fold(leaf, |child, _| MetadataValue::Array(vec![child]));
    let value = if field.is_empty() {
        value
    } else {
        MetadataValue::Object(BTreeMap::from([(field.into(), value)]))
    };
    *model
        .traits
        .get_mut("example.schema#S")
        .unwrap()
        .get_mut("example.schema#t")
        .unwrap() = value;
    if accepted {
        model.validate_trait_values().unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
        let idl = to_idl(&model).unwrap();
        let doc = parse_document(&idl["example.schema.smithy"]).unwrap();
        let report = assemble_with_diagnostics(&[("round-trip", &doc)]);
        if field == "unknown" {
            let [finding] = report.diagnostics.as_slice() else {
                panic!("{:?}", report.diagnostics);
            };
            assert_eq!(finding.severity(), Severity::Warning);
            assert!(
                matches!(&finding.kind, DiagnosticKind::UnknownTraitField(_, _, path) if path == "$.unknown")
            );
        } else {
            assert_eq!(report.diagnostics.as_slice(), []);
        }
        assert_eq!(report.model.unwrap(), model);
    } else {
        let path = if field.is_empty() {
            "$".into()
        } else {
            format!("$.{field}")
        };
        let path = path + &"[0]".repeat(MAX_NODE_DEPTH - usize::from(!field.is_empty()));
        assert_eq!(
            model.validate_trait_values(),
            Err(DiagnosticKind::InvalidTraitValue {
                target: "example.schema#S".into(),
                trait_id: "example.schema#t".into(),
                reason: format!("{path}: excessive node nesting"),
            })
        );
        let wire_error = format!("node nesting exceeds {MAX_NODE_DEPTH} containers");
        assert_eq!(to_idl(&model).unwrap_err(), wire_error);
        assert_eq!(to_json_ast(&model).unwrap_err(), wire_error);
    }
}

#[test_case("document t", "$[0][0]"; "open root array")]
#[test_case("list t { member: Document }", "$[1][0]"; "typed root array")]
fn locates_constructed_open_node_in_merged_application(schema: &str, path: &str) {
    let first = if schema == "document t" {
        ""
    } else {
        "@t([[1]])"
    };
    let definition = parse_document(&format!("{HEADER}@trait {schema}\n{first} string S")).unwrap();
    let application = format!("{HEADER}apply S @t([[2]])");
    let mut doc = parse_document(&application).unwrap();
    let StatementKind::Apply { traits, .. } = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected apply statement");
    };
    let NodeKind::Array(items) = &mut traits[0].value.as_mut().unwrap().kind else {
        panic!("expected trait array");
    };
    let NodeKind::Array(nested) = &mut items[0].kind else {
        panic!("expected nested array");
    };
    nested[0].kind = NodeKind::Number("+2".into());
    let report = assemble_with_diagnostics(&[("definition", &definition), ("application", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(finding.primary.source, "application");
    assert_eq!(&application[finding.primary.span.clone()], "@t([[2]])");
    assert_eq!(
        finding.kind,
        DiagnosticKind::InvalidTraitValue {
            target: "example.schema#S".into(),
            trait_id: "example.schema#t".into(),
            reason: format!("{path}: invalid number \"+2\""),
        }
    );
    assert!(report.model.is_none());
}

#[test_case(false; "duplicate input key")]
#[test_case(true; "over depth input value")]
fn rejected_input_does_not_invalidate_operation_output(over_depth: bool) {
    let source = format!(
        "{HEADER}operation Get {{ output: Result }}\n@input(foo: 1, bar: 2) structure Result {{}}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected output structure");
    };
    let NodeKind::Object(fields) = &mut shape.annotations.traits[0].value.as_mut().unwrap().kind
    else {
        panic!("expected input object");
    };
    let expected = if over_depth {
        let value = &mut fields[0].1;
        *value = (0..MAX_NODE_DEPTH).fold(value.clone(), |child, _| Node {
            span: child.span.clone(),
            kind: NodeKind::Array(vec![child]),
        });
        DiagnosticKind::NodeDepthExceeded
    } else {
        fields[1].0.value = "foo".into();
        DiagnosticKind::DuplicateTraitObjectKey("foo".into())
    };
    let report = assemble_with_diagnostics(&[("constructed", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(finding.kind, expected);
}

#[test_case(false; "direct shorthand trait with equal values")]
#[test_case(true; "nested apply trait with a malformed first value")]
fn rejects_duplicate_keys_in_constructed_trait_nodes(nested: bool) {
    let definition = parse_document(&format!("{HEADER}@trait document t\nstring S")).unwrap();
    let source = if nested {
        format!(r#"{HEADER}apply S @t([{{key: 1, "other": 2}}, {{key: 3}}])"#)
    } else {
        format!(r#"{HEADER}@t(key: 1, "other": 1) string Direct"#)
    };
    let mut application = parse_document(&source).unwrap();
    assert!(assemble(&[("definition", &definition), ("application", &application)]).is_ok());

    let traits = match &mut application.statements.last_mut().unwrap().kind {
        StatementKind::Shape(shape) => &mut shape.annotations.traits,
        StatementKind::Apply { traits, .. } => traits,
        _ => panic!("expected a trait application"),
    };
    let kind = match &mut traits[0].value.as_mut().unwrap().kind {
        NodeKind::Array(items) => &mut items[0].kind,
        kind => kind,
    };
    let NodeKind::Object(fields) = kind else {
        panic!("expected trait object");
    };
    let [(first_key, first_value), (second_key, _)] = fields.as_mut_slice() else {
        panic!("expected two object fields");
    };
    second_key.value.clone_from(&first_key.value);
    if nested {
        first_value.kind = NodeKind::Number("1e".into());
    }
    let first_span = first_key.span.clone();
    let second_span = second_key.span.clone();

    let report =
        assemble_with_diagnostics(&[("definition", &definition), ("application", &application)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::DuplicateTraitObjectKey("key".into())
    );
    assert_eq!(finding.severity(), Severity::Error);
    let first = finding.related.as_ref().unwrap();
    assert_eq!(first.source, "application");
    assert_eq!(first.span, first_span);
    assert_eq!(&source[first.span.clone()], "key");
    assert_eq!(finding.primary.source, "application");
    assert_eq!(finding.primary.span, second_span);
    assert_eq!(&source[finding.primary.span.clone()], "\"other\"");
}

#[test_case("document t", "nested", false; "later malformed Document value")]
#[test_case("document t", "nested", true; "earlier malformed Document value")]
#[test_case("structure t { doc: Document }", "doc", false; "later malformed Document member")]
#[test_case("structure t { doc: Document }", "doc", true; "earlier malformed Document member")]
#[test_case("structure t {}", "unknown", false; "later malformed unknown field")]
#[test_case("structure t {}", "unknown", true; "earlier malformed unknown field")]
fn rejects_malformed_numbers_during_trait_coalescing(
    schema: &str,
    key: &str,
    malformed_first: bool,
) {
    let annotation = format!("@t({key}: [1])");
    let definition = format!("{HEADER}@trait {schema}\n{annotation} string S");
    let application = format!("{HEADER}apply S {annotation}");
    let doc = parse_document(&definition).unwrap();
    let mut applied = parse_document(&application).unwrap();
    assert!(
        assemble_with_diagnostics(&[("definition", &doc), ("apply", &applied)])
            .model
            .is_some()
    );

    let StatementKind::Apply { traits, .. } = &mut applied.statements.last_mut().unwrap().kind
    else {
        panic!("expected apply statement");
    };
    let NodeKind::Object(fields) = &mut traits[0].value.as_mut().unwrap().kind else {
        panic!("expected trait object");
    };
    malform_first_array_number(&mut fields[0].1);

    let mut files = [("definition", &doc), ("apply", &applied)];
    if malformed_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let conflict = &report.diagnostics[0];
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example.schema#S".into(),
            trait_id: "example.schema#t".into(),
        }
    );
    let related = conflict.related.as_ref().unwrap();
    assert_eq!(related.source, files[0].0);
    assert_eq!(conflict.primary.source, files[1].0);
    let spans = if malformed_first {
        [(&application, related), (&definition, &conflict.primary)]
    } else {
        [(&definition, related), (&application, &conflict.primary)]
    };
    for (source, location) in spans {
        assert_eq!(&source[location.span.clone()], annotation);
    }
    if malformed_first {
        let invalid = &report.diagnostics[1];
        assert_eq!(&invalid.primary, related);
        assert_eq!(
            invalid.kind,
            DiagnosticKind::InvalidTraitValue {
                target: "example.schema#S".into(),
                trait_id: "example.schema#t".into(),
                reason: format!("$.{key}[0]: invalid number \"1e\""),
            }
        );
    }
}

#[test_case("1", "1e", false; "incomplete exponent cannot coalesce")]
#[test_case("1", "01", false; "leading zero cannot coalesce")]
#[test_case("1e0", "1e+", false; "missing exponent digits cannot coalesce")]
#[test_case("1", "1.0", false; "integer and decimal categories stay distinct")]
#[test_case("0", "-0", true; "equal integers coalesce")]
#[test_case("1.0", "1e0", true; "equal decimals coalesce")]
fn merges_numeric_metadata_lexemes(left: &str, right: &str, merged: bool) {
    let mut retained = MetadataValue::Number(left.into());
    assert_eq!(
        retained.merge_trait(MetadataValue::Number(right.into()), Some("document")),
        merged
    );
    assert_eq!(retained, MetadataValue::Number(left.into()));
}

#[test]
fn distinguishes_literal_unknown_fields_from_nested_paths() {
    let annotation = r#"@t("a.b": [1], a: {b: [1]})"#;
    let source = format!("{HEADER}@trait structure t {{}}\n{annotation} string S");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected annotated shape");
    };
    let NodeKind::Object(fields) = &mut shape.annotations.traits[0].value.as_mut().unwrap().kind
    else {
        panic!("expected trait object");
    };
    malform_first_array_number(&mut fields[0].1);
    let NodeKind::Object(nested) = &mut fields[1].1.kind else {
        panic!("expected nested object");
    };
    malform_first_array_number(&mut nested[0].1);

    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let paths: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(&source[finding.primary.span.clone()], annotation);
            match &finding.kind {
                DiagnosticKind::InvalidTraitValue { reason, .. } => reason.as_str(),
                DiagnosticKind::UnknownTraitField(_, _, path) => path.as_str(),
                other => panic!("{other:?}"),
            }
        })
        .collect();
    assert_eq!(
        paths,
        [
            r#"$.a.b[0]: invalid number "1e""#,
            "$.a",
            r#"$["a.b"][0]: invalid number "1e""#,
            r#"$["a.b"]"#,
        ]
    );
}

#[test_case("\"\"", r#"$[""]: unknown union member"#; "empty union key")]
#[test_case(r#""a\"b\\c""#, r#"$["a\"b\\c"]: unknown union member"#; "escaped union key")]
#[test_case("other", "$.other: unknown union member"; "union identifier key")]
fn locates_unknown_union_keys(key: &str, reason: &str) {
    rejects_invalid_values(
        &format!("@trait union t {{ v: String }}\n@t({key}: \"x\")"),
        reason,
    );
}

fn malform_first_array_number(node: &mut Node) {
    let NodeKind::Array(items) = &mut node.kind else {
        panic!("expected array");
    };
    assert!(matches!(items[0].kind, NodeKind::Number(_)));
    items[0].kind = NodeKind::Number("1e".into());
}

#[test]
fn round_trips_null_document_union_payload() {
    let source =
        format!("{HEADER}document Payload\n@trait union t {{ v: Payload }}\n@t(v:null) string S");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert_eq!(
        model.traits["example.schema#S"]["example.schema#t"],
        MetadataValue::Object(BTreeMap::from([("v".into(), MetadataValue::Null)]))
    );
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let doc = parse_document(&idl["example.schema.smithy"]).unwrap();
    assert_eq!(assemble(&[("round-trip", &doc)]).unwrap(), model);
}

#[test_case("Relative", "expected absolute shape ID"; "missing namespace separator")]
#[test_case("bad..ns#S", "invalid user shape ID"; "empty namespace segment")]
#[test_case("example.schema#S$member", "invalid user shape ID"; "member suffix on root")]
#[test_case("smithy.api#String", "invalid user shape ID"; "prelude root")]
fn interchange_checks_absolute_root_ids(invalid: &str, reason: &str) {
    let doc = parse_document("$version: \"2.0\"\nnamespace _1.good\nstring _2").unwrap();
    let mut model = assemble(&[("valid", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(
        from_json_ast(&json.replace("_1.good#_2", invalid))
            .unwrap_err()
            .contains(reason)
    );
    let shape = model.shapes.remove("_1.good#_2").unwrap();
    drop(model.shapes.insert(invalid.into(), shape));
    assert!(to_json_ast(&model).unwrap_err().contains(reason));
    assert!(to_idl(&model).unwrap_err().contains(reason));
}

#[test_case("@discriminated", "@discriminated(\"__type\")"; "omitted first")]
#[test_case("@discriminated(\"__type\")", "@discriminated(null)"; "explicit first")]
fn discriminator_normalizes_before_merge(first: &str, second: &str) {
    let source = format!("{HEADER}structure V {{}}\n{first} union U {{ a: V }}\napply U {second}");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert_eq!(
        model.traits["example.schema#U"]["smithy.api#discriminated"],
        MetadataValue::String("__type".into())
    );
    let json = to_json_ast(&model).unwrap().replace("\"__type\"", "null");
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let doc = parse_document(&idl["example.schema.smithy"]).unwrap();
    assert_eq!(assemble(&[("round-trip", &doc)]).unwrap(), model);
}

#[test_case("null", r#""__type""#; "null on declaration")]
#[test_case(r#""__type""#, "null"; "null in apply")]
fn discriminator_normalizes_before_json_apply(first: &str, second: &str) {
    // A separate JSON apply shape can overlay a member's inline traits.
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "example.schema#U":{{"type":"union","members":{{"v":{{"target":"example.schema#V",
                "traits":{{"smithy.api#discriminated":{first}}}}}}}}},
            "example.schema#V":{{"type":"structure"}},
            "example.schema#U$v":{{"type":"apply","traits":{{"smithy.api#discriminated":{second}}}}}
        }}}}"#
    );
    // Equal normalized values reach selector validation: only the union can
    // carry this trait. A different value must fail earlier, during merge.
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        "trait smithy.api#discriminated cannot be applied to example.schema#U$v; expected selector union"
    );
    assert!(
        from_json_ast(&json.replace("__type", "other"))
            .unwrap_err()
            .contains("conflicting trait smithy.api#discriminated on example.schema#U$v")
    );
}

#[test]
fn reports_duplicate_at_the_contributing_apply() {
    let first = parse_document(&format!(
        "{HEADER}@trait @uniqueItems list t {{ member: String }}\n@t([\"one\"]) string S"
    ))
    .unwrap();
    let source = format!("{HEADER}apply S @t([\"two\", \"one\"])");
    let second = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert!(report.model.is_none());
    assert_eq!(finding.primary.source, "second");
    assert_eq!(
        &source[finding.primary.span.clone()],
        "@t([\"two\", \"one\"])"
    );
    assert!(finding.kind.to_string().contains("$[2]: duplicate item"));
}

#[test_case(r#"^a\"b$"#, "a\"b"; "escaped quote")]
#[test_case(r#"^a\\"b$"#, "a\\\"b"; "literal backslash then quote")]
#[test_case(r#"^a\\\"b$"#, "a\\\"b"; "literal backslash then escaped quote")]
#[test_case(r#"^\"..\"$"#, "\"🌷\""; "supplementary character between escaped quotes")]
fn pattern_quotes_preserve_spelling(pattern: &str, value: &str) {
    let input = format!("{HEADER}@trait @pattern({pattern:?}) string t\n@t({value:?}) string S");
    let doc = parse_document(&input).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert_eq!(
        model.traits["example.schema#t"]["smithy.api#pattern"],
        MetadataValue::String(pattern.into())
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let reloaded = parse_document(&idl["example.schema.smithy"]).unwrap();
    assert_eq!(assemble(&[("idl", &reloaded)]).unwrap(), model);
    let bad = parse_document(&input.replace(&format!("@t({value:?})"), "@t(\"wrong\")")).unwrap();
    assert!(
        assemble(&[("bad", &bad)])
            .unwrap_err()
            .to_string()
            .contains("does not match pattern")
    );
}

#[test]
fn orders_merged_trait_findings_by_first_application() {
    let source = format!(
        "{HEADER}@trait list zList {{ member: String }}\n@trait boolean aFlag\n\
         @zList([\"ok\"]) @aFlag(1) string S\napply S @zList([2])"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [list, flag] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&source[list.primary.span.clone()], "@zList([2])");
    assert_eq!(&source[flag.primary.span.clone()], "@aFlag(1)");
    assert!(list.kind.to_string().contains("$[1]: expected string"));
    assert!(flag.kind.to_string().contains("$: expected boolean"));
}

#[test_case("["; "unclosed class")]
#[test_case(r#"\"\"#; "trailing backslash after quote")]
fn reports_invalid_pattern_without_an_application(pattern: &str) {
    let doc = parse_document(&format!("{HEADER}@pattern({pattern:?}) string Text")).unwrap();
    let error = assemble(&[("input", &doc)]).unwrap_err();
    assert!(error.to_string().contains("invalid pattern"));
}

#[test]
fn diagnoses_shared_invalid_pattern_at_each_definition() {
    let source = format!(
        "{HEADER}@trait list t {{ member: First }}\n@t([\"x\", \"x\"]) string S\n\
         @pattern(\"[\") string First\n@pattern(\"[\") string Second"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    let expected: Vec<_> = source.match_indices("@pattern").map(|(i, _)| i).collect();
    assert_eq!(
        [first.primary.span.start, second.primary.span.start],
        expected.as_slice()
    );
    assert!(first.kind.to_string().contains("invalid pattern"));
    assert!(second.kind.to_string().contains("invalid pattern"));
}

#[test_case(false; "target pattern")]
#[test_case(true; "member override")]
fn checks_pattern_through_repeated_collection_items(use_override: bool) {
    let pattern = r#"@pattern("^ok$")"#;
    let (member, target) = if use_override {
        (pattern, r#"@pattern("^no$")"#)
    } else {
        ("", pattern)
    };
    let source = format!(
        "{HEADER}@trait list t {{ {member} member: Text }}\n\
        {target} string Text\n@t([\"ok\",\"ok\",\"ok\"]) string S"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let invalid = json.replacen("\"ok\"", "\"no\"", 1);
    assert!(
        from_json_ast(&invalid)
            .unwrap_err()
            .contains("$[0]: does not match pattern")
    );
    assert!(to_idl(&model).is_ok());
}

#[test_case("max", "1E+", "1", true, false; "short power below wide positive maximum")]
#[test_case("min", "1E-", "1", true, false; "short power above wide negative minimum")]
#[test_case("min", "1E+", "1", false, false; "wide positive minimum preserves text")]
#[test_case("max", "-1E+", "-1", false, false; "negative coefficient reverses power ordering")]
#[test_case("max", "1E+", "1", false, true; "wide supplied power exceeds short maximum")]
fn checks_range_with_wide_exponents(
    bound: &str,
    prefix: &str,
    short: &str,
    accepted: bool,
    wide_value: bool,
) {
    let wide = format!("{prefix}{}", "9".repeat(4096));
    let (limit, actual) = if wide_value {
        (short, wide.as_str())
    } else {
        (wide.as_str(), short)
    };
    let values = vec![actual; if accepted { 1024 } else { 1 }].join(",");
    let body = format!(
        "@range({bound}:{limit}) bigDecimal D\n@trait list t {{ member: D }}\n@t([{values}])"
    );
    if accepted {
        accepts_valid_values(&body);
    } else {
        let reason = format!("$[0]: smithy.api#range {bound} {limit}, found {actual}");
        rejects_invalid_values(&body, &reason);
    }
}

#[test_case("1e9", &format!("0.{}1e100", "0".repeat(90)); "offset cancels width gap")]
#[test_case("1e1000000000000000000000000000000000000000", "10e999999999999999999999999999999999999999"; "positive exponent carry")]
#[test_case("1e-1000000000000000000000000000000000000000", "0.1e-999999999999999999999999999999999999999"; "negative exponent borrow")]
fn checks_equal_range_endpoints_with_different_exponents(limit: &str, actual: &str) {
    accepts_valid_values(&format!(
        "@trait @range(min:{limit},max:{limit}) bigDecimal t\n@t({actual})"
    ));
}

#[test_case("", false; "empty selector")]
#[test_case("???", false; "invalid syntax")]
#[test_case("???", true; "applications before definition")]
fn malformed_id_ref_selector_reports_definition_once(selector: &str, applications_first: bool) {
    let annotation = format!("@idRef(selector:\"{selector}\")");
    let definition = format!("@trait {annotation} string t");
    let applications = "@t(String) string S\n@t(Integer) string Other";
    let text = if applications_first {
        format!("{HEADER}{applications}\n{definition}")
    } else {
        format!("{HEADER}{definition}\n{applications}")
    };
    let doc = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(report.model.is_none());
    assert_eq!(&text[error.primary.span.clone()], annotation);
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitValue { target, trait_id, reason }
        if target == "example.schema#t" && trait_id == "smithy.api#idRef"
        && reason.starts_with("$.selector: invalid or unsupported selector"))
    );
}

#[test_case("Relative", "expected absolute shape ID"; "invalid idRef grammar")]
#[test_case("example.schema#S$missing", "does not exist"; "missing idRef member")]
#[test_case("smithy.api#Integer", "does not match selector"; "existing incompatible idRef")]
fn interchange_checks_id_refs(invalid: &str, reason: &str) {
    let doc = parse_document(&format!(
        "{HEADER}@trait @idRef(failWhenMissing: true, selector:\"string\") string t\n\
        @t(\"smithy.api#String\") string S"
    ))
    .unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("smithy.api#String", invalid);
    assert!(from_json_ast(&json).unwrap_err().contains(reason));
    drop(model.traits.get_mut("example.schema#S").unwrap().insert(
        "example.schema#t".into(),
        MetadataValue::String(invalid.into()),
    ));
    assert!(to_json_ast(&model).unwrap_err().contains(reason));
    assert!(to_idl(&model).unwrap_err().contains(reason));
}

#[test_case("example.schema#n", "\"9223372036854775808\"", "\"9223372036854775809\"", "range max"; "quoted bound")]
#[test_case("example.schema#b", "\"AA==\"", "\"!\"", "invalid Base64"; "blob encoding")]
#[test_case("example.schema#f", "0", "\"Infinity\"", "range max"; "special float")]
#[test_case("example.schema#p", "\"ok\"", "\"no\"", "does not match pattern"; "pattern")]
#[test_case("smithy.api#auth", "[\"smithy.api#noAuth\"]", "[\"smithy.api#noAuth\",\"smithy.api#noAuth\"]", "duplicate item"; "prelude uniqueness")]
#[test_case("smithy.api#auth", "[\"smithy.api#noAuth\"]", "[\"smithy.api#String\"]", "does not match selector"; "private prelude auth reference selector")]
#[test_case("smithy.api#trait", r#"{"breakingChanges":[{"change":"add"},{"change":"add"}]}"#, r#"{"breakingChanges":[{"change":"add"},{"change":"ADD"}]}"#, "$.breakingChanges[1].change: expected enum value"; "private prelude enum membership")]
fn interchange_checks_constraints(id: &str, valid: &str, invalid: &str, reason: &str) {
    let kind = if id == "smithy.api#auth" {
        "service"
    } else {
        "string"
    };
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
        "example.schema#n":{{"type":"bigInteger","traits":{{"smithy.api#trait":{{}},"smithy.api#range":{{"max":"9223372036854775808"}}}}}},
        "example.schema#b":{{"type":"blob","traits":{{"smithy.api#trait":{{}}}}}},
        "example.schema#f":{{"type":"float","traits":{{"smithy.api#trait":{{}},"smithy.api#range":{{"max":1}}}}}},
        "example.schema#p":{{"type":"string","traits":{{"smithy.api#trait":{{}},"smithy.api#pattern":"^ok$"}}}},
        "example.schema#S":{{"type":"{kind}","traits":{{"{id}":VALUE}}}}
        }}}}"#
    );
    let model = from_json_ast(&json.replace("VALUE", valid)).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert!(to_idl(&model).is_ok());
    let error = from_json_ast(&json.replace("VALUE", invalid)).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test_case("enum E {\n", "v", "", "}\n", "v1023"; "native enum wire value")]
#[test_case("@enum([\n", "{value:\"v", "\"},", "]) string E\n", "v1023"; "legacy enum wire value")]
#[test_case("@idRef(failWhenMissing:true) string E\nstructure Wide {\n", "v", ": String", "}\n", "example.schema#Wide$v1023"; "idRef member name")]
#[test_case("@idRef(selector:\"structure > member\") string E\nstructure Wide {\n", "v", ": String", "}\n", "example.schema#Wide$v1023"; "shared idRef selector outputs")]
fn checks_repeated_values_against_wide_definitions(
    opening: &str,
    member_prefix: &str,
    member_suffix: &str,
    closing: &str,
    wire: &str,
) {
    let mut source = format!("{HEADER}{opening}");
    for i in 0..1024 {
        writeln!(source, "{member_prefix}{i}{member_suffix}").unwrap();
    }
    let values = vec![format!("{wire:?}"); 1024].join(",");
    write!(
        source,
        "{closing}@trait list t {{ member: E }}\n@t([{values}]) string S"
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("enum", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(to_idl(&model).is_ok());
}

#[test]
fn validates_wide_objects_and_orders_unknown_fields() {
    let mut source = format!("{HEADER}@trait structure t {{\nzLast: String\naFirst: String\n");
    for i in 0..1024 {
        writeln!(source, "f{i}: String").unwrap();
    }
    source.push_str("}\n@t(\n");
    for i in 0..1024 {
        writeln!(source, "f{i}: \"ok\"").unwrap();
    }
    let clean = parse_document(&format!("{source}) string S")).unwrap();
    let model = assemble(&[("wide", &clean)]).unwrap();
    model.validate_trait_values().unwrap();
    source.push_str("zUnknown: 1, zLast: 1, aUnknown: 1, aFirst: 1) string S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("wide", &doc)]);
    let paths: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| match &finding.kind {
            DiagnosticKind::InvalidTraitValue { reason, .. } => reason.split_once(':').unwrap().0,
            DiagnosticKind::UnknownTraitField(_, _, path) => path,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(paths, ["$.zLast", "$.aFirst", "$.aUnknown", "$.zUnknown"]);
}

#[test]
fn orders_sparse_wide_structure_findings_at_contributing_application() {
    let mut source = format!(
        "{HEADER}@pattern(\"^root$\") string Text\n\
         @mixin structure Base {{ @pattern(\"^member$\") zValue: Text }}\n\
         structure Row with [Base] {{\n@required yMissing: String\n"
    );
    for i in 0..1024 {
        writeln!(source, "f{i}: String").unwrap();
    }
    let rows = vec![r#"{zValue:"member",yMissing:"set",aNull:"set"}"#; 1024].join(",");
    write!(
        source,
        "@required aNull: String\n}}\n@trait list records {{ member: Row }}\n\
         @records([{rows}]) string S"
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("rows", &doc)]).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert!(to_idl(&model).is_ok());

    let annotation = r#"@records([{zExtra:1,aNull:null,zValue:"root",aExtra:2}])"#;
    let application = format!("{HEADER}apply S {annotation}");
    let apply = parse_document(&application).unwrap();
    let report = assemble_with_diagnostics(&[("rows", &doc), ("apply", &apply)]);
    assert!(report.model.is_none());
    let reasons: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            assert_eq!(finding.primary.source, "apply");
            assert_eq!(&application[finding.primary.span.clone()], annotation);
            match &finding.kind {
                DiagnosticKind::InvalidTraitValue { reason, .. } => reason,
                DiagnosticKind::UnknownTraitField(_, _, path) => path,
                other => panic!("{other:?}"),
            }
        })
        .collect();
    assert_eq!(
        reasons,
        [
            r#"$[1024].zValue: does not match pattern "^member$""#,
            "$[1024]: missing required member yMissing",
            "$[1024].aNull: unexpected null",
            "$[1024].aExtra",
            "$[1024].zExtra",
        ]
    );
}

#[test_case("1024.0001", false; "distinct decimal")]
#[test_case("1024e0", true; "equivalent decimal")]
fn checks_typed_uniqueness_of_sparse_wide_structures(last: &str, duplicate: bool) {
    let mut schema = String::from("structure Row {\n");
    for i in 0..1024 {
        writeln!(schema, "f{i}: String").unwrap();
    }
    let mut rows = String::new();
    for i in 1..=1024 {
        write!(rows, "{{amount:{i}}},").unwrap();
    }
    let body = format!(
        "{schema}amount: BigDecimal\n}}\n@trait @uniqueItems list t {{ member: Row }}\n\
         @t([{rows}{{amount:{last:?}}}])"
    );
    if duplicate {
        rejects_invalid_values(&body, "$[1024]: duplicate item");
    } else {
        accepts_valid_values(&body);
    }
}

#[test]
fn traverses_recursive_schema_to_node_depth_limit() {
    let depth = MAX_NODE_DEPTH;
    let value = format!(
        "{}{{}}{}",
        "{child:".repeat(depth - 1),
        "}".repeat(depth - 1)
    );
    accepts_valid_values(&format!(
        "@trait structure t {{ child: Child }}\nstructure Child {{ child: Child }}\n@t({value})"
    ));
}

#[test_case("example.schema#Row", true; "equivalent recursive declaration visits each node once")]
#[test_case("smithy.api#String", false; "conflicting recursive declaration is ambiguous")]
fn repeated_constructed_member(target: &str, compatible: bool) {
    let depth = MAX_NODE_DEPTH - 2;
    let row = format!("{}{{}}{}", "{child:".repeat(depth), "}".repeat(depth));
    let source = format!(
        "{HEADER}structure Row {{ child: Row }}\n\
         @trait @uniqueItems list rows {{ member: Row }}\n@rows([{row}]) string S"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("input", &doc)]).unwrap();
    let ResolvedShape::Structure(members) = model.shapes.get_mut("example.schema#Row").unwrap()
    else {
        panic!("expected Row structure");
    };
    let mut repeated = members[0].clone();
    repeated.target = target.into();
    members.push(repeated);
    let result = model.validate_trait_values();
    if compatible {
        result.unwrap();
    } else {
        assert!(
            matches!(result, Err(DiagnosticKind::InvalidTraitValue { reason, .. })
            if reason == "$[0]: conflicting targets for member child")
        );
    }
}

#[test_case(false, false; "duplicate at the limit")]
#[test_case(true, false; "over-limit duplicates")]
#[test_case(true, true; "over-limit arrays do not lower descendants")]
fn assembles_constructed_unique_items_at_depth_boundary(over_limit: bool, array_leaf: bool) {
    let nest = |mut leaf: Node| {
        if array_leaf {
            leaf.kind = NodeKind::Array(vec![Node {
                span: leaf.span.clone(),
                kind: NodeKind::ShapeId("Missing".into()),
            }]);
        }
        (2..MAX_NODE_DEPTH + usize::from(over_limit)).fold(leaf, |child, _| Node {
            span: child.span.clone(),
            kind: NodeKind::Object(vec![(
                rusty_smithy_ast::SpannedText {
                    value: "child".into(),
                    span: child.span.clone(),
                },
                child,
            )]),
        })
    };
    let source = format!(
        "{HEADER}structure Row {{ child: Row, note: String }}\n\
         @trait @uniqueItems list t {{ member: Row }}\n@t([{{note: \"seed\"}}]) string S"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected shape");
    };
    let NodeKind::Array(items) = &mut shape.annotations.traits[0].value.as_mut().unwrap().kind
    else {
        panic!("expected trait array");
    };
    let leaf = items.pop().unwrap();
    let span = leaf.span.clone();
    items.push(nest(leaf));
    let annotation = "@t([{note: \"seed\"}])";
    let application = format!("{HEADER}apply S {annotation}");
    let mut apply = parse_document(&application).unwrap();
    let StatementKind::Apply { traits, .. } = &mut apply.statements.last_mut().unwrap().kind else {
        panic!("expected apply statement");
    };
    let NodeKind::Array(items) = &mut traits[0].value.as_mut().unwrap().kind else {
        panic!("expected trait array");
    };
    let leaf = items.pop().unwrap();
    let applied_span = leaf.span.clone();
    items.push(nest(leaf));

    let report = assemble_with_diagnostics(&[("constructed", &doc), ("apply", &apply)]);
    assert!(report.model.is_none());
    if over_limit {
        assert_eq!(report.diagnostics.len(), 2, "{:?}", report.diagnostics);
        for (finding, (source, span)) in report
            .diagnostics
            .iter()
            .zip([("constructed", span), ("apply", applied_span)])
        {
            assert_eq!(finding.severity(), Severity::Error);
            assert_eq!(finding.primary.source, source);
            assert_eq!(finding.primary.span, span);
            assert_eq!(finding.kind, DiagnosticKind::NodeDepthExceeded);
        }
    } else {
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{:?}", report.diagnostics);
        };
        assert_eq!(finding.primary.source, "apply");
        assert_eq!(&application[finding.primary.span.clone()], annotation);
        assert_eq!(
            finding.kind,
            DiagnosticKind::InvalidTraitValue {
                target: "example.schema#S".into(),
                trait_id: "example.schema#t".into(),
                reason: "$[1]: duplicate item".into(),
            }
        );
    }
}

#[test_case("count: 2", Severity::Error, "$[1].count"; "invalid member after merge")]
#[test_case("extra: 2", Severity::Warning, "$[1].extra"; "unknown field after merge")]
fn locates_merged_elements(field: &str, severity: Severity, path: &str) {
    let first = parse_document(SCHEMA.split_once("apply S").unwrap().0).unwrap();
    let annotation = format!("@records([{{choice: {{flag: true}}, {field}}}])");
    let source = format!("{HEADER}apply S {annotation}");
    let second = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(finding.primary.source, "second");
    assert_eq!(&source[finding.primary.span.clone()], annotation);
    assert_eq!(finding.severity(), severity);
    assert!(finding.kind.to_string().contains(path));
    assert_eq!(report.model.is_some(), severity == Severity::Warning);
    if let Some(model) = report.model {
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
        assert!(to_idl(&model).unwrap()["example.schema.smithy"].contains("extra"));
    }
}

#[test]
fn interchange_rechecks_user_schema() {
    let doc = parse_document(SCHEMA).unwrap();
    let mut model = assemble(&[("schema", &doc)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("\"count\":1", "\"count\":2");
    assert!(from_json_ast(&json).unwrap_err().contains("range max 1"));
    let traits = model.traits.get_mut("example.schema#S").unwrap();
    drop(traits.insert(
        "example.schema#records".into(),
        MetadataValue::Array(Vec::new()),
    ));
    assert!(to_json_ast(&model).unwrap_err().contains("length min 2"));
    assert!(to_idl(&model).unwrap_err().contains("length min 2"));
}
